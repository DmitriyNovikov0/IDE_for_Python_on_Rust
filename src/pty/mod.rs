//! The tool process: a PTY the window can read and write.
//! «Запустить», pip and npm run here.

mod session;

pub use session::{log_path, PtySession};
