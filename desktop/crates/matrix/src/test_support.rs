//! Aides de test : un store local « déjà connu » fabriqué **sans réseau** (session enregistrée + deux salons).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use matrix_sdk::ruma::{device_id, room_id, user_id};
use matrix_sdk::{RoomInfo, RoomState, SessionMeta, SessionTokens, StateChanges};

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
    let client = open_stored_client(homeserver, data_dir).await.expect("client hors ligne");
    let session = matrix_sdk::authentication::matrix::MatrixSession {
        meta: SessionMeta {
            user_id: user_id!("@alice:localhost").to_owned(),
            device_id: device_id!("RECETTEOFFLINE").to_owned(),
        },
        tokens: SessionTokens { access_token: "jeton-de-test-factice".to_owned(), refresh_token: None },
    };
    save_session(&client, &session).await.expect("session enregistrée");
    remember_homeserver(&client, data_dir).expect("homeserver mémorisé");

    let mut changes = StateChanges::new("s_local_1".to_owned());
    changes.add_room(RoomInfo::new(room_id!("!un:localhost"), RoomState::Joined));
    changes.add_room(RoomInfo::new(room_id!("!deux:localhost"), RoomState::Joined));
    client.state_store().save_changes(&changes).await.expect("salons enregistrés");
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
