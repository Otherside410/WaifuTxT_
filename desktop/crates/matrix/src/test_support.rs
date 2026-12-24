//! Aides de test : un store local « déjà connu » fabriqué **sans réseau** (session enregistrée + deux salons).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::ruma::{room_id, OwnedDeviceId, UserId};
use matrix_sdk::{RoomInfo, RoomState, SessionMeta, SessionTokens, StateChanges};
use serde_json::{json, Value};

use crate::client::{open_stored_client, remember_homeserver, save_session};

/// Homeserver qui ne répond jamais : le port 1 de la boucle locale refuse la connexion aussitôt.
pub(crate) const DEAD_HOMESERVER: &str = "http://127.0.0.1:1";

pub(crate) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("waifu-matrix-offline-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Écrit dans `data_dir` ce que laisse une vraie connexion : session dans le store chiffré, homeserver
/// mémorisé, deux salons joints. Aucun accès réseau (jeton factice, serveur inexistant).
pub(crate) async fn seed_store(data_dir: &Path, homeserver: &str) {
    let client = seed_device(data_dir, homeserver, "@alice:localhost", "RECETTEOFFLINE").await;
    let mut changes = StateChanges::new("s_local_1".to_owned());
    changes.add_room(RoomInfo::new(room_id!("!un:localhost"), RoomState::Joined));
    changes.add_room(RoomInfo::new(room_id!("!deux:localhost"), RoomState::Joined));
    client.state_store().save_changes(&changes).await.expect("salons enregistrés");
}

/// Comme [`seed_store`], pour un appareil donné et sans salon. Le jeton factice nomme l'appareil (voir [`HomeServer`]).
pub(crate) async fn seed_device(data_dir: &Path, homeserver: &str, user: &str, device: &str) -> matrix_sdk::Client {
    let client = open_stored_client(homeserver, data_dir).await.expect("client hors ligne");
    let session = matrix_sdk::authentication::matrix::MatrixSession {
        meta: SessionMeta {
            user_id: UserId::parse(user).expect("identifiant de test"),
            device_id: OwnedDeviceId::from(device),
        },
        tokens: SessionTokens { access_token: format!("jeton-de-test/{user}/{device}"), refresh_token: None },
    };
    save_session(&client, &session).await.expect("session enregistrée");
    remember_homeserver(&client, data_dir).expect("homeserver mémorisé");
    client
}

/// Faux homeserver sur la boucle locale : répond en JSON et retient les requêtes, pour vérifier ce que le SDK envoie vraiment.
/// Une connexion par requête ; une route inconnue répond 404 `M_UNRECOGNIZED`.
pub(crate) struct FakeServer {
    url: String,
    requests: Arc<Mutex<Vec<(String, String, String)>>>,
    refused: Arc<Mutex<Vec<String>>>,
}

impl FakeServer {
    pub(crate) fn start(answer: impl Fn(&str, &str) -> Option<serde_json::Value> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("port local");
        let url = format!("http://{}", listener.local_addr().expect("adresse"));
        let (requests, refused) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::<String>::new())));
        let (log, denied, answer) = (Arc::clone(&requests), Arc::clone(&refused), Arc::new(answer));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, denied, answer) = (Arc::clone(&log), Arc::clone(&denied), Arc::clone(&answer));
                std::thread::spawn(move || {
                    let Some((method, path, body)) = read_request(&stream) else { return };
                    log.lock().expect("journal").push((method.clone(), path.clone(), body));
                    let (status, json) = if denied.lock().expect("refus").iter().any(|part| path.contains(part.as_str())) {
                        ("403 Forbidden", serde_json::json!({ "errcode": "M_FORBIDDEN", "error": "refus de test" }))
                    } else {
                        match answer(&method, &path) {
                            Some(json) => ("200 OK", json),
                            None => ("404 Not Found", serde_json::json!({ "errcode": "M_UNRECOGNIZED", "error": "route de test absente" })),
                        }
                    };
                    let json = json.to_string();
                    let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", json.len());
                    let _ = (&stream).write_all(format!("{head}{json}").as_bytes());
                });
            }
        });
        Self { url, requests, refused }
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// Oublie les requêtes déjà reçues.
    pub(crate) fn clear(&self) {
        self.requests.lock().expect("journal").clear();
    }

    /// Répond désormais 403 aux chemins qui contiennent `part`.
    pub(crate) fn refuse(&self, part: &str) {
        self.refused.lock().expect("refus").push(part.to_owned());
    }

    fn matching(&self, method: &str, part: &str) -> Vec<String> {
        let requests = self.requests.lock().expect("journal");
        requests.iter().filter(|(m, path, _)| m == method && path.contains(part)).map(|(_, _, body)| body.clone()).collect()
    }

    pub(crate) fn count(&self, method: &str, part: &str) -> usize {
        self.matching(method, part).len()
    }

    /// Corps de la dernière requête `method` dont le chemin contient `part`.
    pub(crate) fn body(&self, method: &str, part: &str) -> serde_json::Value {
        let bodies = self.matching(method, part);
        let last = bodies.last().unwrap_or_else(|| panic!("aucune requête {method} …{part} ; reçues : {:?}", self.requests.lock().expect("journal")));
        serde_json::from_str(last).expect("corps JSON")
    }
}

/// Méthode, chemin (décodé) et corps d'une requête HTTP/1.1 à `Content-Length`.
fn read_request(stream: &TcpStream) -> Option<(String, String, String)> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let Some((name, value)) = header.trim_end().split_once(':') else { break };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let path = ["%21!", "%3A:", "%40@", "%24$"].iter().fold(path, |path, code| path.replace(&code[..3], &code[3..]));
    Some((method, path, String::from_utf8(body).ok()?))
}

/// Faux homeserver sur la boucle locale, réduit à ce qu'il faut pour que plusieurs appareils se vérifient : clés d'appareil,
/// identités, signatures et messages `to-device`. Rien ne sort de la machine.
pub(crate) struct HomeServer {
    url: String,
    state: Arc<Mutex<ServerState>>,
}

#[derive(Default)]
struct ServerState {
    /// Clés publiées, par (utilisateur, appareil).
    devices: HashMap<(String, String), Value>,
    /// Identité de signature croisée : `master_keys`, `self_signing_keys`, `user_signing_keys`, par utilisateur.
    identities: HashMap<(&'static str, String), Value>,
    /// Messages en attente, par (utilisateur, appareil).
    inbox: HashMap<(String, String), Vec<Value>>,
    /// Appareils à prévenir que des clés ont changé.
    stale: HashSet<(String, String)>,
    known: HashSet<(String, String)>,
    syncs: u64,
}

impl HomeServer {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("port local");
        let url = format!("http://{}", listener.local_addr().expect("adresse"));
        let state = Arc::new(Mutex::new(ServerState::default()));
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = Arc::clone(&shared);
                std::thread::spawn(move || {
                    let Some(request) = DeviceRequest::read(&stream) else { return };
                    // Attente courte d'une synchronisation sans nouveauté : évite une boucle serrée sans ralentir les tests.
                    for _ in 0..10 {
                        if !request.path.ends_with("/sync") || state.lock().expect("état").has_news(&request.device) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let answer = state.lock().expect("état").answer(&request);
                    let (status, body) = match answer {
                        Some(body) => ("200 OK", body),
                        None => ("404 Not Found", json!({ "errcode": "M_NOT_FOUND", "error": "route de test absente" })),
                    };
                    let body = body.to_string();
                    let head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close", body.len());
                    let _ = (&stream).write_all(format!("{head}\r\n\r\n{body}").as_bytes());
                });
            }
        });
        Self { url, state }
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// Attend que `count` appareils de `user` aient publié leurs clés.
    pub(crate) async fn wait_for_devices(&self, user: &str, count: usize) {
        for _ in 0..600 {
            if self.state.lock().expect("état").devices.keys().filter(|(owner, _)| owner == user).count() >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("les appareils de {user} n'ont pas publié leurs clés");
    }
}

impl ServerState {
    fn has_news(&self, device: &(String, String)) -> bool {
        !self.known.contains(device) || self.stale.contains(device) || self.inbox.get(device).is_some_and(|inbox| !inbox.is_empty())
    }

    fn keys_changed(&mut self) {
        self.stale = self.known.clone();
    }

    fn answer(&mut self, request: &DeviceRequest) -> Option<Value> {
        let (user, body) = (request.device.0.clone(), &request.body);
        let path = request.path.strip_prefix("/_matrix/client/").unwrap_or(&request.path);
        let path = path.split_once('/').map_or(path, |(_, path)| path);
        Some(match path {
            "versions" => json!({ "versions": ["v1.1", "v1.5", "v1.11"] }),
            "sync" => {
                self.known.insert(request.device.clone());
                self.syncs += 1;
                let changed: Vec<&String> =
                    if self.stale.remove(&request.device) { self.devices.keys().map(|(user, _)| user).collect() } else { Vec::new() };
                json!({
                    "next_batch": format!("s{}", self.syncs),
                    "device_lists": { "changed": changed },
                    "device_one_time_keys_count": { "signed_curve25519": 50 },
                    "to_device": { "events": self.inbox.remove(&request.device).unwrap_or_default() },
                })
            }
            "keys/upload" => {
                if body["device_keys"].is_object() {
                    self.devices.insert(request.device.clone(), body["device_keys"].clone());
                    self.keys_changed();
                }
                json!({ "one_time_key_counts": { "signed_curve25519": 50 } })
            }
            "keys/query" => {
                let mut answer = json!({ "device_keys": {}, "master_keys": {}, "self_signing_keys": {}, "user_signing_keys": {} });
                for asked in body["device_keys"].as_object().into_iter().flat_map(|users| users.keys()) {
                    for ((owner, device), keys) in self.devices.iter().filter(|((owner, _), _)| owner == asked) {
                        answer["device_keys"][owner][device] = keys.clone();
                    }
                    for ((kind, owner), key) in self.identities.iter().filter(|((_, owner), _)| owner == asked) {
                        if *kind != "user_signing_keys" || *owner == user {
                            answer[*kind][owner] = key.clone();
                        }
                    }
                }
                answer
            }
            "keys/device_signing/upload" => {
                for (sent, kind) in [("master_key", "master_keys"), ("self_signing_key", "self_signing_keys"), ("user_signing_key", "user_signing_keys")] {
                    self.identities.insert((kind, user.clone()), body[sent].clone());
                }
                self.keys_changed();
                json!({})
            }
            "keys/signatures/upload" => {
                for (owner, signed) in body.as_object()? {
                    for (id, object) in signed.as_object()? {
                        let target = match self.devices.get_mut(&(owner.clone(), id.clone())) {
                            Some(device) => device,
                            None => self.identities.get_mut(&("master_keys", owner.clone()))?,
                        };
                        for (signer, signatures) in object["signatures"].as_object()? {
                            for (key, signature) in signatures.as_object()? {
                                target["signatures"][signer][key] = signature.clone();
                            }
                        }
                    }
                }
                self.keys_changed();
                json!({ "failures": {} })
            }
            "keys/claim" => json!({ "one_time_keys": {} }),
            _ if path.starts_with("sendToDevice/") => {
                let kind = path.split('/').nth(1)?;
                for (target, devices) in body["messages"].as_object()? {
                    for (device, content) in devices.as_object()? {
                        let everyone = self.known.iter().filter(|(user, id)| user == target && (device == "*" || id == device));
                        for recipient in everyone.cloned().collect::<Vec<_>>() {
                            let event = json!({ "type": kind, "sender": user, "content": content });
                            self.inbox.entry(recipient).or_default().push(event);
                        }
                    }
                }
                json!({})
            }
            _ => return None,
        })
    }
}

/// Requête HTTP/1.1 à `Content-Length` ; l'appareil est lu dans le jeton factice de [`seed_device`].
struct DeviceRequest {
    path: String,
    device: (String, String),
    body: Value,
}

impl DeviceRequest {
    fn read(stream: &TcpStream) -> Option<Self> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let path = line.split_whitespace().nth(1)?.split('?').next()?.to_owned();
        let (mut length, mut device) = (0, (String::new(), String::new()));
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).ok()?;
            let Some((name, value)) = header.trim_end().split_once(':') else { break };
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().ok()?,
                "authorization" => {
                    let mut token = value.trim().split('/').skip(1).map(str::to_owned);
                    device = (token.next()?, token.next()?);
                }
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        Some(Self { path, device, body: serde_json::from_slice(&body).unwrap_or(Value::Null) })
    }
}

/// Requête reçue par [`fake_server`].
#[derive(Debug, Clone)]
pub(crate) struct Request {
    pub method: String,
    pub target: String,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Request {
    pub(crate) fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
}

pub(crate) type Requests = std::sync::Arc<std::sync::Mutex<Vec<Request>>>;

/// Faux homeserver sur la boucle locale : note chaque requête et répond ce que dit `answer` (code et corps JSON). Matrix 1.16 est
/// annoncé d'office. Rien ne sort de la machine.
pub(crate) fn fake_server(answer: impl Fn(&Request) -> (u16, serde_json::Value) + Send + Sync + 'static) -> (String, Requests) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::Arc;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port local");
    let url = format!("http://{}", listener.local_addr().expect("adresse"));
    let requests = Requests::default();
    let (seen, answer) = (Arc::clone(&requests), Arc::new(answer));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (seen, answer) = (Arc::clone(&seen), Arc::clone(&answer));
            std::thread::spawn(move || {
                let mut reader = BufReader::new(&stream);
                let (mut line, mut length, mut content_type) = (String::new(), 0, String::new());
                let _ = reader.read_line(&mut line);
                for header in reader.by_ref().lines().map_while(Result::ok).take_while(|header| !header.is_empty()) {
                    let (name, value) = header.split_once(':').unwrap_or_default();
                    match name.to_ascii_lowercase().as_str() {
                        "content-length" => length = value.trim().parse().unwrap_or(0),
                        "content-type" => content_type = value.trim().to_owned(),
                        _ => {}
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let mut words = line.split_whitespace().map(str::to_owned);
                let (method, target) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
                let request = Request { method, target, content_type, body };
                let (status, body) = if request.target.contains("/_matrix/client/versions") {
                    (200, serde_json::json!({ "versions": ["v1.1", "v1.11", "v1.16"] }))
                } else {
                    seen.lock().expect("requêtes").push(request.clone());
                    answer(&request)
                };
                let body = body.to_string();
                let head = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close", body.len());
                let _ = (&stream).write_all(format!("{head}\r\n\r\n{body}").as_bytes());
            });
        }
    });
    (url, requests)
}
