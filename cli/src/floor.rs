//! The host's deny floor (design D7 of `add-cell-hierarchy`): what no
//! egress policy reaches. The kernel always holds in it the host's own
//! addresses as the guest sees them, the card's network and every private,
//! loopback and link-local range (change `wider-deny-floor`); `rhizo up`
//! adds the addresses of the host's interfaces and `--deny` rules, and
//! carves out the model endpoint (`--model`) and `--allow-host-port`
//! exceptions, each an exact TCP endpoint, what `--allow` names, and for
//! builder cells only the package proxy (`--index`, design D5 of
//! `add-cell-modules`). A client giving a cell `--egress model` for
//! an endpoint not carved out opens it for that cell, in the cell's own
//! policy ([`opening`]); only with a kernel of the protocol before does it
//! carve that endpoint out for every cell.
//!
//! The server records the floor in the state file, and a client changes it
//! there and in the kernel together, under a lock, so that two clients
//! carving at once keep both endpoints.

use crate::client::Client;
use crate::state::{Dir, Info};
use crate::tree::{endpoint_rule, parse_rule};
use rhizo_control::{PREVIOUS, Proto, Request, Rule};
use std::net::Ipv4Addr;
use xtask::vmm::Vmm;

/// Most rules in each part of the floor (`rhizo_cap::limits::FLOOR_MAX`).
pub const MAX: usize = 64;

/// The floor options of `rhizo up`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// `--model HOST:PORT` (or a URL naming them).
    pub model: Option<String>,
    /// `--deny CIDR`.
    pub deny: Vec<String>,
    /// `--allow RULE`: an endpoint or a range.
    pub allow: Vec<String>,
    /// `--allow-host-port PORT`.
    pub allow_host_ports: Vec<u16>,
    /// `--index HOST:PORT`: the package proxy, for builders only.
    pub index: Option<String>,
}

impl Options {
    /// Takes `flag`'s `value` if it is a floor option; `Ok(false)` if not.
    pub fn take(&mut self, flag: &str, value: &str) -> Result<bool, String> {
        match flag {
            "--model" => self.model = Some(value.into()),
            "--index" => self.index = Some(value.into()),
            "--deny" => {
                deny_rule(value)?;
                self.deny.push(value.into());
            }
            "--allow" => {
                parse_rule(value)?;
                self.allow.push(value.into());
            }
            "--allow-host-port" => self.allow_host_ports.push(
                value
                    .parse()
                    .ok()
                    .filter(|&p| p != 0)
                    .ok_or_else(|| format!("--allow-host-port {value}: a port"))?,
            ),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The options again, for the server `rhizo up` starts.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(model) = &self.model {
            args.extend(["--model".into(), model.clone()]);
        }
        for cidr in &self.deny {
            args.extend(["--deny".into(), cidr.clone()]);
        }
        for rule in &self.allow {
            args.extend(["--allow".into(), rule.clone()]);
        }
        for port in &self.allow_host_ports {
            args.extend(["--allow-host-port".into(), port.to_string()]);
        }
        if let Some(index) = &self.index {
            args.extend(["--index".into(), index.clone()]);
        }
        args
    }

    /// The floor these options give on `vmm`, on a host whose interfaces
    /// have the addresses `own`.
    pub fn floor(&self, vmm: Vmm, own: &[Ipv4Addr]) -> Result<Floor, String> {
        let mut deny = self
            .deny
            .iter()
            .map(|c| deny_rule(c))
            .collect::<Result<Vec<_>, _>>()?;
        for ip in own {
            let rule = deny_rule(&ip.to_string())?;
            if !deny.iter().any(|d| within(rule.addr, d)) {
                deny.push(rule);
            }
        }
        let model = self
            .model
            .as_deref()
            .map(|m| crate::agent::guest_endpoint(m, vmm).and_then(|e| endpoint_rule(&e)))
            .transpose()?;
        let index = self
            .index
            .as_deref()
            .map(|i| crate::agent::guest_endpoint(i, vmm).and_then(|e| endpoint_rule(&e)))
            .transpose()?;
        let host = xtask::hostnet::host_address(vmm);
        let mut carved: Vec<Rule> = model.into_iter().collect();
        for rule in &self.allow {
            carved.push(parse_rule(rule)?);
        }
        for port in &self.allow_host_ports {
            carved.push(endpoint_rule(&format!("{host}:{port}"))?);
        }
        if deny.len() > MAX || carved.len() > MAX {
            return Err(format!(
                "the deny floor holds at most {MAX} rules of each kind, the {} addresses of \
                 this host's interfaces among those denied (a `--deny` range that holds them \
                 takes one rule for all)",
                own.len()
            ));
        }
        Ok(Floor {
            deny,
            carved,
            model,
            index: index.into_iter().collect(),
        })
    }
}

/// `--deny CIDR`: every protocol and port of `A.B.C.D[/N]`.
fn deny_rule(cidr: &str) -> Result<Rule, String> {
    parse_rule(&format!("any:{cidr}:0-65535")).map_err(|_| format!("--deny {cidr}: A.B.C.D/N"))
}

/// Whether `ip` is in the network of `rule`.
fn within(ip: [u8; 4], rule: &Rule) -> bool {
    let bits = |ip: [u8; 4]| u32::from(Ipv4Addr::from(ip));
    let mask = u32::MAX
        .checked_shl(32 - u32::from(rule.prefix))
        .unwrap_or(0);
    (bits(ip) ^ bits(rule.addr)) & mask == 0
}

/// The IPv4 addresses of this host's interfaces but its loopback's, which
/// the kernel holds in the floor itself.
pub fn own_addresses() -> Result<Vec<Ipv4Addr>, String> {
    let mut list = std::ptr::null_mut();
    // SAFETY: `list` is where `getifaddrs` puts the list it makes.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        let e = std::io::Error::last_os_error();
        return Err(format!("cannot list this host's addresses: {e}"));
    }
    let (mut own, mut at) = (Vec::new(), list);
    // SAFETY: `at` is an entry of the list, which is freed only below, or
    // null at its end.
    while let Some(entry) = unsafe { at.as_ref() } {
        // SAFETY: an entry's address is null or a socket address.
        let family = unsafe { entry.ifa_addr.as_ref() }.map(|a| a.sa_family);
        if family == Some(libc::AF_INET as libc::sa_family_t) {
            // SAFETY: a socket address of `AF_INET` is a `sockaddr_in`.
            let addr = unsafe { entry.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned() };
            let ip = Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr));
            if !ip.is_loopback() {
                own.push(ip);
            }
        }
        at = entry.ifa_next;
    }
    // SAFETY: `list` came from `getifaddrs`, and nothing refers to it now.
    unsafe { libc::freeifaddrs(list) };
    Ok(own)
}

/// The floor the kernel holds, and the model endpoint `rhizo up` named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Floor {
    pub deny: Vec<Rule>,
    pub carved: Vec<Rule>,
    pub model: Option<Rule>,
    /// Carved out for builder cells only (protocol 6).
    pub index: Vec<Rule>,
}

impl Floor {
    /// The request that gives it to the kernel.
    pub fn request(&self) -> Request {
        Request::Floor {
            deny: self.deny.clone(),
            carved: self.carved.clone(),
            index: self.index.clone(),
        }
    }

    /// Its lines in the state file.
    pub fn encode(&self) -> String {
        let list = |rules: &[Rule]| rules.iter().map(text).collect::<Vec<_>>().join(",");
        let mut out = format!(
            "floor_deny={}\nfloor_carved={}\n",
            list(&self.deny),
            list(&self.carved)
        );
        if let Some(m) = &self.model {
            out += &format!("model={}\n", text(m));
        }
        if !self.index.is_empty() {
            out += &format!("floor_index={}\n", list(&self.index));
        }
        out
    }

    /// The floor in a state file's `text`, if it has one.
    pub fn decode(text: &str) -> Option<Self> {
        let field = |name: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
        };
        let list = |v: &str| {
            v.split(',')
                .filter(|s| !s.is_empty())
                .map(|r| parse_rule(r).ok())
                .collect::<Option<Vec<_>>>()
        };
        Some(Floor {
            deny: list(field("floor_deny")?)?,
            carved: list(field("floor_carved")?)?,
            model: match field("model") {
                Some(m) => Some(parse_rule(m).ok()?),
                None => None,
            },
            index: list(field("floor_index").unwrap_or_default())?,
        })
    }
}

/// A rule as `rhizo` takes it: `tcp:10.0.2.2/32:11434-11434`.
pub fn text(r: &Rule) -> String {
    let proto = match r.proto {
        Proto::Tcp => "tcp",
        Proto::Udp => "udp",
        Proto::Any => "any",
    };
    let [a, b, c, d] = r.addr;
    format!("{proto}:{a}.{b}.{c}.{d}/{}:{}-{}", r.prefix, r.lo, r.hi)
}

/// The rule that opens the model endpoint `endpoint` (`IP:PORT`) in the
/// deny floor for the cell whose policy holds it, and no other (design D1
/// of `floor-openings-per-cell`); without the mark if the floor carves it
/// out already. A kernel of the version before knows no mark: there it is
/// carved out for every cell, which is said.
pub fn opening(client: &mut Client, endpoint: &str) -> Result<Rule, String> {
    let model = parse_rule(&format!("tcp:{endpoint}"))?;
    let floor = client.info.floor.as_ref();
    if floor.is_some_and(|f| f.carved.contains(&model)) {
        return Ok(model);
    }
    if client.protocol == PREVIOUS {
        let dir = client.dir.clone();
        carve(client, &dir, model)?;
        eprintln!(
            "[rhizo] this VM's kernel (protocol {}) opens {endpoint} to every cell whose egress \
             allows it, not to this one alone",
            PREVIOUS
        );
        return Ok(model);
    }
    Ok(Rule {
        opens: true,
        ..model
    })
}

/// Carves `model`, the endpoint a cell is given `--egress model` for, out
/// of the floor of `client`'s VM if it is not yet: in the kernel, then in
/// the state file.
fn carve(client: &mut Client, dir: &Dir, model: Rule) -> Result<(), String> {
    let lock = std::fs::File::create(dir.floor_lock())
        .map_err(|e| format!("cannot lock the floor: {e}"))?;
    lock.lock()
        .map_err(|e| format!("cannot lock the floor: {e}"))?;
    let mut info = Info::read(dir).ok_or("the VM is down")?;
    let mut floor = info.floor.clone().unwrap_or_default();
    if floor.carved.contains(&model) {
        return Ok(());
    }
    if floor.carved.len() == MAX {
        return Err(format!("the deny floor already carves out {MAX} endpoints"));
    }
    floor.carved.push(model);
    client.call(&floor.request())?;
    info.floor = Some(floor);
    info.write(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(words: &str) -> Result<Options, String> {
        let mut o = Options::default();
        let w: Vec<&str> = words.split_whitespace().collect();
        for pair in w.chunks(2) {
            assert!(o.take(pair[0], pair[1])?, "{}", pair[0]);
        }
        Ok(o)
    }

    /// Spec `control-plane`, "A model endpoint is opened for its cell":
    /// the rule carries the opening and the floor stays as it is, unless
    /// the kernel knows no opening, where it is carved out as before.
    #[test]
    fn an_opening_is_the_cells_unless_the_kernel_knows_none() {
        use std::io::{Read, Write};
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-opening-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.socket()).unwrap();
        let connect = |protocol: u8| {
            let info = format!(
                "pid={}\nvmm_pid=1\nvmm=fake\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n\
                 protocol={protocol}\n",
                std::process::id()
            );
            Info::decode(&info).unwrap().write(&dir).unwrap();
            Client::connect(&dir).unwrap()
        };
        let plain = endpoint_rule("10.0.2.2:8080").unwrap();
        let carved = |dir: &Dir| Info::read(dir).unwrap().floor.unwrap_or_default().carved;

        let mut client = connect(rhizo_control::VERSION);
        let rule = opening(&mut client, "10.0.2.2:8080").unwrap();
        let marked = Rule {
            opens: true,
            ..plain
        };
        assert_eq!((rule, carved(&dir)), (marked, vec![]));
        drop(listener.accept().unwrap());

        let mut client = connect(PREVIOUS);
        let (mut kernel, _) = listener.accept().unwrap();
        let floor = Floor {
            carved: vec![plain],
            ..Floor::default()
        };
        let sent = floor.request().encode_as(PREVIOUS, 1).unwrap();
        let answer = std::thread::spawn(move || {
            let mut got = vec![0; sent.len()];
            kernel.read_exact(&mut got).unwrap();
            assert_eq!(got, sent);
            let done = rhizo_control::Message::Done {
                ns: 1,
                body: rhizo_control::Body::None,
            };
            let mut frame = done.encode(1);
            frame[2] = PREVIOUS;
            kernel.write_all(&frame).unwrap();
        });
        assert_eq!(opening(&mut client, "10.0.2.2:8080"), Ok(plain));
        answer.join().unwrap();
        assert_eq!(carved(&dir), [plain]);
        // Carved out already: nothing more to ask.
        assert_eq!(opening(&mut client, "10.0.2.2:8080"), Ok(plain));
        let _ = std::fs::remove_dir_all(&dir.0);
    }

    /// The floor holds the addresses of the host's interfaces beside
    /// `--deny`, one rule for those a range holds; `--allow` opens an
    /// endpoint or a range (change `wider-deny-floor`).
    #[test]
    fn the_floor_holds_this_hosts_addresses_and_opens_what_is_named() {
        let o = options(
            "--deny 203.0.113.0/24 --allow tcp:192.168.1.5:5432 --allow any:10.8.0.0/16:0-65535",
        )
        .unwrap();
        let own = [[203, 0, 113, 7], [198, 51, 100, 7], [192, 168, 1, 20]].map(Ipv4Addr::from);
        let floor = o.floor(Vmm::QemuMicrovm, &own).unwrap();
        let rules = |t: &[&str]| t.iter().map(|t| parse_rule(t).unwrap()).collect::<Vec<_>>();
        assert_eq!(
            floor.deny,
            rules(&[
                "any:203.0.113.0/24:0-65535",
                "any:198.51.100.7:0-65535",
                "any:192.168.1.20:0-65535"
            ])
        );
        assert_eq!(
            floor.carved,
            rules(&["tcp:192.168.1.5:5432", "any:10.8.0.0/16:0-65535"])
        );
        assert_eq!(options(&o.args().join(" ")).unwrap(), o);
        assert!(options("--allow 10.0.0.0/8").is_err());
        let many: Vec<Ipv4Addr> = (0..=MAX as u32).map(|i| Ipv4Addr::from(i << 8)).collect();
        let e = o.floor(Vmm::QemuMicrovm, &many).unwrap_err();
        assert!(e.contains("65 addresses of this host"), "{e}");
        let all = options("--deny 0.0.0.0/0").unwrap();
        assert_eq!(all.floor(Vmm::QemuMicrovm, &many).unwrap().deny.len(), 1);
    }

    /// The address this host would send from is one of its interfaces'.
    #[test]
    fn own_addresses_have_the_one_packets_leave_from() {
        let own = own_addresses().unwrap();
        assert!(own.iter().all(|ip| !ip.is_loopback()), "{own:?}");
        let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        // Connecting a UDP socket sends nothing. Without a route, no check.
        if s.connect("192.0.2.1:9").is_ok()
            && let std::net::IpAddr::V4(from) = s.local_addr().unwrap().ip()
            && !from.is_loopback()
        {
            assert!(own.contains(&from), "{from} in {own:?}");
        }
    }

    #[test]
    fn up_options_give_the_floor() {
        let o = options(
            "--model http://localhost:11434 --deny 192.168.0.0/16 --deny 10.9.9.9 \
             --allow-host-port 5432 --index 127.0.0.1:3141",
        )
        .unwrap();
        let floor = o.floor(Vmm::QemuMicrovm, &[]).unwrap();
        let rule = |t: &str| parse_rule(t).unwrap();
        assert_eq!(
            floor.deny,
            [
                rule("any:192.168.0.0/16:0-65535"),
                rule("any:10.9.9.9/32:0-65535")
            ]
        );
        // On QEMU's user network the host is its gateway.
        let host = xtask::hostnet::host_address(Vmm::QemuMicrovm);
        let model = rule(&format!("tcp:{host}:11434"));
        assert_eq!(floor.carved, [model, rule(&format!("tcp:{host}:5432"))]);
        assert_eq!(floor.model, Some(model));
        // The package proxy, carved out for builders only.
        assert_eq!(floor.index, [rule(&format!("tcp:{host}:3141"))]);
        // The server gets the same options.
        let again = options(&o.args().join(" ")).unwrap();
        assert_eq!(again, o);
        assert!(options("--deny 300.0.0.0/8").is_err());
        assert!(options("--allow-host-port 0").is_err());
        assert!(options("--allow-host-port http").is_err());
        let mut o = Options::default();
        assert_eq!(o.take("--memory", "1"), Ok(false));
        let many = (0..=MAX)
            .map(|i| format!("--deny 10.{i}.0.0/16"))
            .collect::<Vec<_>>();
        assert!(
            options(&many.join(" "))
                .unwrap()
                .floor(Vmm::QemuMicrovm, &[])
                .is_err()
        );
    }

    #[test]
    fn the_floor_round_trips_in_the_state_file() {
        let floor = options(
            "--model 10.0.2.2:8080 --deny 172.16.0.0/12 --allow-host-port 22 \
             --index 127.0.0.1:3141",
        )
        .unwrap()
        .floor(Vmm::QemuMicrovm, &[])
        .unwrap();
        assert_eq!(Floor::decode(&floor.encode()), Some(floor));
        let empty = Floor::default();
        assert_eq!(Floor::decode(&empty.encode()), Some(empty));
        assert_eq!(Floor::decode("pid=1\n"), None, "a server that sent none");
        assert_eq!(Floor::decode("floor_deny=bad\nfloor_carved=\n"), None);
    }
}
