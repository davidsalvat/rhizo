//! `chat URL MODEL [no-tools]`: the agent on its standard input and output.
//! It ends at the end of its input.

#![forbid(unsafe_code)]

use rhizo_chat::{agent, model::Model, skills::Skills, tools::TOOLS};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (url, name, tools) = match &args[..] {
        [url, name] => (url, name, TOOLS),
        [url, name, none] if none == "no-tools" => (url, name, &[][..]),
        _ => {
            let _ = writeln!(io::stderr(), "usage: chat URL MODEL [no-tools]");
            return ExitCode::from(2);
        }
    };
    let url = url.to_string_lossy();
    let Some(model) = Model::at(&url) else {
        let _ = writeln!(io::stderr(), "chat: {url}: not http://IP:PORT");
        return ExitCode::from(2);
    };
    // Whoever read the output is gone when it cannot be written.
    let _ = agent::run(
        model,
        name.as_bytes(),
        tools,
        Skills::of(Path::new("/skills")),
        io::stdin().lock(),
        io::stdout(),
    );
    ExitCode::SUCCESS
}
