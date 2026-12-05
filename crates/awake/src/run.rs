//! `awake [run]`: a foreground session owned by this process.

use crate::cli::RunArgs;
use crate::engine::{self, Cmd, Mode};
use awake_core::platform::Platform;
use awake_platform::{MacPlatform, signals};
use std::io::Write as _;
use std::sync::Arc;

pub fn run(args: RunArgs) -> i32 {
    signals::block_handled();
    signals::ignore_sigpipe();
    let p: Arc<dyn Platform> = Arc::new(MacPlatform::new());
    let req = match args.to_request(&*p) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("awake: {e}");
            return e.exit_code();
        }
    };
    let (h, done, join) = engine::spawn(p.clone(), Mode::Foreground { quiet: args.quiet });
    let tx = h.tx.clone();
    if let Err(e) = signals::spawn_waiter(move |sig| {
        let _ = tx.send(Cmd::Signal(sig));
    }) {
        eprintln!("awake: cannot start signal thread: {e}");
        return 1;
    }
    match h.start(req) {
        Ok(info) => {
            if !args.quiet {
                let _ = writeln!(std::io::stderr(), "{}", info.line);
            }
        }
        Err(e) => {
            eprintln!("awake: {e}");
            let _ = join.join();
            return e.exit_code();
        }
    }
    let end = match done.recv() {
        Ok(e) => e,
        Err(_) => {
            eprintln!("awake: engine stopped unexpectedly");
            return 1;
        }
    };
    let _ = join.join();
    if !args.quiet && end.reason != "command_exited" {
        let _ = writeln!(std::io::stderr(), "awake: ended ({})", end.reason);
    }
    end.exit_code
}
