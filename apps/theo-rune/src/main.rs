use std::path::PathBuf;

fn main() {
    let socket = std::env::var_os("PLATINUM_THEO_RUNE_SOCKET").map(PathBuf::from);
    if std::env::args().any(|a| a == "--bridge-daemon") {
        let sock = socket.expect("PLATINUM_THEO_RUNE_SOCKET must be set for --bridge-daemon");
        let shared = std::sync::Arc::new(std::sync::Mutex::new(
            theo_rune::bridge::SharedBridgeState::default(),
        ));
        #[cfg(unix)]
        {
            let handle = theo_rune::bridge::spawn_bridge_listener(sock, shared)
                .expect("start platinum.theo-rune-bridge/1 Unix socket");
            let _ = handle.join();
        }
        return;
    }
    rune::App::new(theo_rune::spec(socket)).run();
}
