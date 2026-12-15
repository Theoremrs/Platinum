use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use rune::{Env, Runtime};

fn main() {
    let socket = std::env::var_os("PLATINUM_THEO_RUNE_SOCKET").map(PathBuf::from);
    let auth_token = std::env::var("PLATINUM_THEO_RUNE_TOKEN").ok();

    if std::env::args().any(|a| a == "--bridge-daemon") {
        let sock = socket.expect("PLATINUM_THEO_RUNE_SOCKET must be set for --bridge-daemon");
        let (shared, cmd_rx) = theo_rune::bridge::SharedBridgeState::try_with_runtime(auth_token)
            .expect("invalid PLATINUM_THEO_RUNE_TOKEN (fail-closed)");

        #[cfg(unix)]
        let listener_handle = theo_rune::bridge::spawn_bridge_listener(sock, shared.clone())
            .expect("start hardened platinum.theo-rune-bridge/1 Unix socket");

        let mut rt = Runtime::new(
            theo_rune::TheoCompanion::new(shared.clone(), Some(cmd_rx)),
            theo_rune::view,
            theo_rune::WINDOW_SIZE,
            Env::new(true, 2.0),
        );
        let started = Instant::now();
        rt.frame(1.0 / 60.0);

        while rt.shell_request != Some(rune::Shell::Quit) {
            let now = started.elapsed().as_secs_f64();
            let changed = rt.update_if(|s, tx| s.poll(now, tx));
            if changed {
                rt.frame(1.0 / 60.0);
            }
            if rt.shell_request == Some(rune::Shell::Quit)
                || shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .shutdown_requested
            {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        #[cfg(unix)]
        let _ = listener_handle.join();
        return;
    }

    let app_spec = theo_rune::try_spec(socket, auth_token)
        .expect("failed to initialize Theo (Rune) companion");
    rune::App::new(app_spec).run();
}
