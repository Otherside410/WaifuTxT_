//! Instance unique : le premier processus tient un verrou dans le dossier de données et écoute sur la boucle locale ; un second
//! lancement lui demande de passer au premier plan, puis s'arrête. Bibliothèque standard seulement, même code sous Linux et Windows.

use std::fs::{self, File, TryLockError};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

const LOCK_FILE: &str = "instance.lock";
const PORT_FILE: &str = "instance.port";
/// Seule demande comprise ; tout autre contenu est ignoré. Elle ne peut que montrer la fenêtre.
const FOCUS_REQUEST: &[u8] = b"waifuchat:focus\n";
const TIMEOUT: Duration = Duration::from_secs(2);

/// Résultat de [`claim`].
pub enum Instance {
    /// Ce processus est le seul.
    First(Guard),
    /// Un autre tourne déjà ; `true` s'il a bien reçu la demande de premier plan.
    AlreadyRunning(bool),
}

/// À garder en vie autant que l'application : le verrou tombe avec elle, même après un arrêt brutal.
pub struct Guard {
    _lock: File,
    listener: TcpListener,
}

pub fn claim(data_dir: &Path) -> std::io::Result<Instance> {
    fs::create_dir_all(data_dir)?;
    let lock = File::options().create(true).truncate(false).write(true).open(data_dir.join(LOCK_FILE))?;
    match lock.try_lock() {
        Ok(()) => {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            // Écrit après le verrou : un port laissé par un processus mort est toujours remplacé.
            fs::write(data_dir.join(PORT_FILE), listener.local_addr()?.port().to_string())?;
            Ok(Instance::First(Guard { _lock: lock, listener }))
        }
        Err(TryLockError::WouldBlock) => Ok(Instance::AlreadyRunning(ask_focus(data_dir).is_ok())),
        Err(TryLockError::Error(err)) => Err(err),
    }
}

fn ask_focus(data_dir: &Path) -> std::io::Result<()> {
    let port = fs::read_to_string(data_dir.join(PORT_FILE))?;
    let port: u16 = port.trim().parse().map_err(|_| std::io::ErrorKind::InvalidData)?;
    let mut stream = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), TIMEOUT)?;
    stream.write_all(FOCUS_REQUEST)
}

impl Guard {
    /// Appelle `on_focus` à chaque demande, depuis un fil dédié. Renvoie le verrou, à garder.
    pub fn listen(self, on_focus: impl Fn() + Send + 'static) -> std::io::Result<File> {
        let Self { _lock: lock, listener } = self;
        std::thread::Builder::new().name("instance-unique".to_owned()).spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; FOCUS_REQUEST.len()];
                let read = stream.set_read_timeout(Some(TIMEOUT)).and_then(|()| stream.read_exact(&mut request));
                if read.is_ok() && request == FOCUS_REQUEST {
                    on_focus();
                }
            }
        })?;
        Ok(lock)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn a_second_launch_wakes_the_first_and_a_later_one_takes_its_place() {
        let dir = std::env::temp_dir().join(format!("waifu-instance-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let Instance::First(guard) = claim(&dir).expect("verrou") else { panic!("premier lancement") };
        let (tx, focus) = mpsc::channel();
        let lock = guard.listen(move || tx.send(()).expect("canal")).expect("écoute");

        // Une connexion étrangère ne réveille rien et ne bloque pas la suivante.
        let port: u16 = fs::read_to_string(dir.join(PORT_FILE)).expect("port").parse().expect("nombre");
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connexion").write_all(b"GET / HTTP/1.1\r\n\r\n").expect("envoi");
        assert!(matches!(claim(&dir).expect("verrou"), Instance::AlreadyRunning(true)));
        focus.recv_timeout(Duration::from_secs(5)).expect("fenêtre demandée");
        assert!(focus.try_recv().is_err(), "une seule demande");

        drop(lock);
        assert!(matches!(claim(&dir).expect("verrou"), Instance::First(_)), "place libre, malgré l'ancien fichier de port");
        let _ = fs::remove_dir_all(&dir);
    }
}
