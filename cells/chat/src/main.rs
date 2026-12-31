//! `chat URL MODEL [no-tools|bun|design THERE]`: the agent on its standard input
//! and output.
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
        [url, name, design, _] if design == "design" => (url, name, &[][..], None),
        _ => {
            let _ = writeln!(
                io::stderr(),
                "usage: chat URL MODEL [no-tools|bun|design THERE]"
            );
            return ExitCode::from(2);
        }
    };
    let url = url.to_string_lossy();
    let Some(model) = Model::at(&url) else {
        let _ = writeln!(io::stderr(), "chat: {url}: not http://IP:PORT");
        return ExitCode::from(2);
    };
    // Whoever read the output is gone when it cannot be written.
    if let [_, _, _, there] = &args[..] {
        let input = io::stdin().lock();
        let _ = agent::design(
            model,
            name.as_bytes(),
            there.as_bytes(),
            input,
            io::stdout(),
        );
        return ExitCode::SUCCESS;
    }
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
