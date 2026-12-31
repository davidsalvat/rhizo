//! `chat URL MODEL [no-tools|bun]`: the agent on its standard input and output.
//! It ends at the end of its input.

#![forbid(unsafe_code)]

use rhizo_chat::tools::{BUN, TOOLS};
use rhizo_chat::{agent, far::Far, model::Model, skills::Skills};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (url, name, tools, far) = match &args[..] {
        [url, name] => (url, name, TOOLS, None),
        [url, name, none] if none == "no-tools" => (url, name, &[][..], None),
        [url, name, bun] if bun == "bun" => (url, name, BUN, Some(Far::default())),
        _ => {
            let _ = writeln!(io::stderr(), "usage: chat URL MODEL [no-tools|bun]");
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
        far,
        Skills::of(Path::new("/skills")),
        io::stdin().lock(),
        io::stdout(),
    );
    ExitCode::SUCCESS
}
