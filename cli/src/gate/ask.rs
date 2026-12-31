//! The side of the commands that start agents: they ask the gate for a path to
//! the model, and give the agent that. None gives it the model's own address,
//! whatever happens to the gate.

use super::model::Server;
use crate::client::Client;
use crate::state::Dir;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use xtask::vmm::Vmm;

/// How long a command waits for the gate, which may be starting again.
const PATIENCE: Duration = Duration::from_secs(15);

/// The way of one agent to its model.
#[derive(Debug, PartialEq)]
pub struct Way {
    /// `IP:PORT` of the gate, as cells see it.
    pub endpoint: String,
    pub path: String,
    /// What the agent asks. Its path is a secret between the agent and the
    /// gate: it is shown nowhere.
    pub url: String,
}

/// A way of its own to `model` of the server at `llm`, for an agent of the VM.
pub fn open(client: &Client, llm: &str, model: &str) -> Result<Way, String> {
    let seen = xtask::hostnet::host_address(Vmm::parse(&client.info.vmm)?);
    let open = json!({ "do": "open", "server": server(client, llm)?, "model": model });
    let (port, path) = ask(&client.dir, &open, PATIENCE)?;
    let endpoint = format!("{seen}:{port}");
    let url = format!("http://{endpoint}/{path}");
    Ok(Way {
        endpoint,
        path,
        url,
    })
}

/// Has the agent with `path` get `model` of `server` from its next question
/// on.
pub fn change(dir: &Dir, path: &str, server: &Server, model: &str) -> Result<(), String> {
    let model = json!({ "do": "model", "path": path, "server": server, "model": model });
    ask(dir, &model, PATIENCE).map(|_| ())
}

/// Where the cells of `dir`'s VM find the gate, for one that was saved with a
/// path: alone it opens no model.
pub fn endpoint(dir: &Dir, vmm: Vmm) -> Result<String, String> {
    let port = std::fs::read_to_string(dir.gate_port()).ok();
    let port: Option<u16> = port.and_then(|p| p.trim().parse().ok());
    let port = port.ok_or("no agent was ever given a model here: there is no gate to name")?;
    Ok(format!("{}:{port}", xtask::hostnet::host_address(vmm)))
}

/// The server at `llm`, which may also name this host as the VM's cells do.
pub fn server(client: &Client, llm: &str) -> Result<Server, String> {
    let vmm = Vmm::parse(&client.info.vmm)?;
    // On a card of its own that address is this host's too; QEMU's network
    // stands for this host's loopback.
    let only_there = xtask::hostnet::guest_address(vmm) == "127.0.0.1";
    let seen = xtask::hostnet::host_address(vmm);
    Server::new(on_host(llm, only_there.then_some(seen))?)
}

/// `llm` as this host has it. `--llm` may also name its `loopback` as cells
/// see it.
fn on_host(llm: &str, loopback: Option<&str>) -> Result<String, String> {
    let rest = llm.split_once("://").map_or(llm, |(_, rest)| rest);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (ip, port) = host
        .rsplit_once(':')
        .ok_or_else(|| format!("`{llm}` names no port (http://HOST:PORT)"))?;
    let ip = match Some(ip) == loopback {
        true => "127.0.0.1",
        false => ip,
    };
    Ok(format!("http://{ip}:{port}/{path}"))
}

/// Asks the gate of `dir` for `what`: its port and the path that it is about,
/// within `patience`.
pub(super) fn ask(dir: &Dir, what: &Value, patience: Duration) -> Result<(u16, String), String> {
    let until = Instant::now() + patience;
    let log = dir.log();
    loop {
        let to = UnixStream::connect(dir.gate_socket()).map_err(|e| {
            format!(
                "this VM has no model gate ({e}): its server is older than this `rhizo`, or {} \
                 says why. `rhizo down` and `rhizo up` start one",
                log.display()
            )
        })?;
        let left = until.saturating_duration_since(Instant::now());
        let left = left.max(Duration::from_millis(1));
        let _ = to.set_read_timeout(Some(left));
        let mut said = String::new();
        let heard = writeln!(&to, "{what}").and_then(|()| BufReader::new(&to).read_line(&mut said));
        // One that ends before its answer is started again.
        if !matches!(heard, Ok(n) if n > 0) {
            if Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            return Err(format!(
                "the model gate did not answer in {} s: try again; {} may say why",
                patience.as_secs(),
                log.display()
            ));
        }
        let said: Value = serde_json::from_str(&said).map_err(|e| format!("the gate: {e}"))?;
        let port = said["port"].as_u64().and_then(|p| p.try_into().ok());
        return match (port, said["path"].as_str()) {
            (Some(port), Some(path)) => Ok((port, path.into())),
            _ => Err(said["why"]
                .as_str()
                .unwrap_or("the gate gave no path")
                .into()),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// Runs [`ask`] in a state directory of its own, with `gate` in the place
    /// of the gate: what it answers to the connections it gets.
    fn asked(name: &str, gate: Option<Vec<&'static str>>) -> Result<(u16, String), String> {
        let dir = std::env::temp_dir().join(format!("rhizo-ask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir = Dir(dir);
        dir.create()?;
        if let Some(says) = gate {
            let socket = UnixListener::bind(dir.gate_socket()).unwrap();
            std::thread::spawn(move || {
                let mut kept = Vec::new();
                for say in says {
                    let (to, _) = socket.accept().unwrap();
                    BufReader::new(&to).read_line(&mut String::new()).unwrap();
                    match say {
                        "ends" => drop(to),
                        "waits" => kept.push(to),
                        say => writeln!(&to, "{say}").unwrap(),
                    }
                }
                std::thread::sleep(Duration::from_secs(60));
            });
        }
        let got = ask(&dir, &json!({}), Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&dir.0);
        got
    }

    /// A command gets a path from the gate or says why it has none, in a
    /// bounded time.
    #[test]
    fn without_the_gate_there_is_no_way() {
        let gives = r#"{"port":5,"path":"p"}"#;
        assert_eq!(asked("gives", Some(vec![gives])), Ok((5, "p".into())));
        let ended = asked("ends", Some(vec!["ends", "ends", gives]));
        assert_eq!(ended, Ok((5, "p".into())), "it was started again");
        for (name, gate, why) in [
            ("none", None, "this VM has no model gate"),
            ("waits", Some(vec!["waits"]), "did not answer in 2 s"),
            ("refuses", Some(vec![r#"{"why":"full"}"#]), "full"),
            ("odd", Some(vec!["{}"]), "gave no path"),
        ] {
            let got = asked(name, gate).unwrap_err();
            assert!(got.contains(why), "{name}: {got}");
        }
    }

    #[test]
    fn a_saved_agent_finds_the_gate_by_its_port() {
        let dir = std::env::temp_dir().join(format!("rhizo-gate-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir = Dir(dir);
        dir.create().unwrap();
        let at = || endpoint(&dir, Vmm::QemuMicrovm);
        assert!(at().unwrap_err().contains("no gate to name"));
        std::fs::write(dir.gate_port(), "7000\n").unwrap();
        assert_eq!(at(), Ok("10.0.2.2:7000".into()));
        let _ = std::fs::remove_dir_all(&dir.0);
    }

    #[test]
    fn a_server_is_as_this_host_has_it() {
        let qemu = Some("10.0.2.2");
        for (llm, loopback, has) in [
            ("http://127.0.0.1:1", qemu, "http://127.0.0.1:1/"),
            ("localhost:1/v1", qemu, "http://localhost:1/v1"),
            ("http://10.0.2.2:1/a/v1", qemu, "http://127.0.0.1:1/a/v1"),
            ("http://192.168.1.5:1", qemu, "http://192.168.1.5:1/"),
            ("http://172.16.0.1:1", None, "http://172.16.0.1:1/"),
        ] {
            assert_eq!(on_host(llm, loopback).as_deref(), Ok(has), "{llm}");
        }
        assert!(on_host("http://127.0.0.1", qemu).is_err(), "no port");
    }
}
