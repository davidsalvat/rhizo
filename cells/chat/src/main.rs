//! `chat [--page] [--steps N] URL MODEL [no-tools|bun|python|design THERE|check THERE|write THERE]`:
//! the agent on its standard input and output, with `N` model requests at most
//! for a message. With `--page` its answers have what `rhizo web` shows.
//! It ends at the end of its input.

#![forbid(unsafe_code)]

use rhizo_chat::agent::{Role, STEPS};
use rhizo_chat::tools::{BUN, PYTHON, TOOLS};
use rhizo_chat::{agent, far::Far, model::Model, skills::Skills};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::ExitCode;

fn usage() -> ExitCode {
    let _ = writeln!(
        io::stderr(),
        "usage: chat [--page] [--steps N] URL MODEL [no-tools|bun|python|design THERE|check THERE|write THERE]"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (page, args) = match &args[..] {
        [flag, rest @ ..] if flag == "--page" => (true, rest),
        all => (false, all),
    };
    let (steps, args) = match args {
        [flag, n, rest @ ..] if flag == "--steps" => {
            (n.to_str().and_then(|n| n.parse().ok()).unwrap_or(0), rest)
        }
        all => (STEPS, all),
    };
    let (url, name, tools, far) = match args {
        _ if steps == 0 => return usage(),
        [url, name] => (url, name, TOOLS, None),
        [url, name, none] if none == "no-tools" => (url, name, &[][..], None),
        [url, name, bun] if bun == "bun" => (url, name, BUN, Some(Far::default())),
        [url, name, py] if py == "python" => (url, name, PYTHON, Some(Far::default())),
        [url, name, role, _] if Role::of(role.as_bytes()).is_some() => (url, name, &[][..], None),
        _ => return usage(),
    };
    let url = url.to_string_lossy();
    let Some(model) = Model::at(&url) else {
        let _ = writeln!(io::stderr(), "chat: {url}: not http://IP:PORT");
        return ExitCode::from(2);
    };
    // Whoever read the output is gone when it cannot be written.
    if let [_, _, role, there] = args
        && let Some(role) = Role::of(role.as_bytes())
    {
        let input = io::stdin().lock();
        let _ = agent::give(
            model,
            name.as_bytes(),
            role,
            there.as_bytes(),
            input,
            io::stdout(),
        );
        return ExitCode::SUCCESS;
    }
    let _ = agent::run(
        model,
        (name.as_bytes(), steps, page),
        tools,
        far,
        Skills::of(Path::new("/skills")),
        io::stdin().lock(),
        io::stdout(),
    );
    ExitCode::SUCCESS
}
