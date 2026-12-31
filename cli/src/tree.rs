//! The cell tree from the command line (protocol version 4, design D14 of
//! `add-cell-hierarchy`): the placement options of `run`, `fork` and
//! `load`, egress policies as people write them, and `rhizo ps --tree`.

use rhizo_control::cell::{Modules, allow};
use rhizo_control::{
    Budgets, CellInfo, Egress, Limits, NetBudget, OnDeadline, OnParentEnd, Placement, Proto, Rule,
};
use std::collections::{HashMap, HashSet};

/// An egress policy as given: `none`, `full`, `model` (the model endpoint
/// as the guest reaches it, from `--llm`), or rules `PROTO:CIDR:PORTS`
/// (`tcp`, `udp` or `any`; one port or `LO-HI`; `allow:` in front is
/// optional), several joined by commas or `--egress` given again.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EgressArg {
    pub full: bool,
    pub model: bool,
    pub rules: Vec<Rule>,
}

/// Placement options as given; `None` is not given.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Place {
    pub parent: Option<u32>,
    pub label: Option<String>,
    pub egress: Option<EgressArg>,
    pub ceiling: Option<EgressArg>,
    pub memory: Option<u64>,
    pub cpu_ns: Option<u64>,
    pub sockets: Option<u32>,
    pub cells: Option<u32>,
    pub on_parent_end: Option<OnParentEnd>,
    pub cpus: Option<u64>,
    pub cpu_weight: Option<u16>,
    pub cpu_max: Option<u32>,
    /// `--llm`: the model endpoint `model` names.
    pub llm: Option<String>,
    /// `--net-rate`, `--net-conns`, `--deadline` (`Some(None)`: `none`)
    /// and `--on-deadline` (design D7 of `add-budgets-v2`).
    pub net_rate: Option<Option<u64>>,
    pub net_conns: Option<Option<u32>>,
    pub deadline: Option<Option<u64>>,
    pub on_deadline: Option<OnDeadline>,
}

impl Place {
    /// Takes `flag` with `value` if it is a placement option; `Ok(false)`
    /// if it is not one.
    pub fn option(&mut self, flag: &str, value: &str) -> Result<bool, String> {
        let n = |v: &str| {
            v.parse::<u32>()
                .map_err(|_| format!("{flag}: `{v}` is not a number"))
        };
        match flag {
            "--parent" => self.parent = Some(n(value)?),
            "--label" => self.label = Some(value.into()),
            "--egress" => egress_arg(&mut self.egress, value)?,
            "--ceiling" => egress_arg(&mut self.ceiling, value)?,
            "--mem" => self.memory = Some(size(value)?),
            "--cpu-time" => self.cpu_ns = Some(time(value)?),
            "--sockets" => self.sockets = Some(n(value)?),
            "--cells" => self.cells = Some(n(value)?),
            "--on-parent-end" => {
                self.on_parent_end = Some(match value {
                    "cascade" => OnParentEnd::Cascade,
                    "promote" => OnParentEnd::Promote,
                    _ => return Err(format!("--on-parent-end {value}: cascade or promote")),
                })
            }
            "--cpus" => self.cpus = Some(cpu_set(value)?),
            "--cpu-weight" => {
                let w = n(value)?;
                if !(1..=10_000).contains(&w) {
                    return Err(format!("--cpu-weight {value}: from 1 to 10000"));
                }
                self.cpu_weight = Some(w as u16);
            }
            "--cpu-max" => self.cpu_max = Some(cpu_max(value)?),
            "--llm" => self.llm = Some(value.into()),
            "--net-rate" => {
                self.net_rate = Some(none_or(value, |v| {
                    size(v).map_err(|_| {
                        format!("--net-rate {v}: bytes per second (256K, 10M) or none")
                    })
                })?)
            }
            "--net-conns" => self.net_conns = Some(none_or(value, n)?),
            "--deadline" => {
                self.deadline = Some(none_or(value, |v| {
                    time(v).map_err(|_| format!("--deadline {v}: a time (90s, 10m) or none"))
                })?)
            }
            "--on-deadline" => {
                self.on_deadline = Some(match value {
                    "suspend" => OnDeadline::Suspend,
                    "kill" => OnDeadline::Kill,
                    _ => return Err(format!("--on-deadline {value}: suspend or kill")),
                })
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Whether only defaults were given.
    pub fn is_default(&self) -> bool {
        *self
            == Place {
                llm: self.llm.clone(),
                ..Place::default()
            }
    }

    /// The limits given; the others unlimited.
    pub fn limits(&self) -> Limits {
        Limits {
            memory: self.memory.unwrap_or(u64::MAX),
            cpu_ns: self.cpu_ns.unwrap_or(u64::MAX),
            sockets: self.sockets.unwrap_or(u32::MAX),
            cells: self.cells.unwrap_or(u32::MAX),
        }
    }

    /// Whether a limit was given.
    pub fn has_limits(&self) -> bool {
        self.memory.is_some()
            || self.cpu_ns.is_some()
            || self.sockets.is_some()
            || self.cells.is_some()
    }

    /// The network budget and deadline given, for a `limits` request: a
    /// part of the budget not given has no limit, so `--net-rate none
    /// --net-conns none` removes the cell's own; the action is `suspend`
    /// unless given (decision 2).
    pub fn budgets(&self) -> Result<Budgets, String> {
        let net = match (self.net_rate, self.net_conns) {
            (None, None) => None,
            (rate, conns) => {
                let b = NetBudget {
                    bps: rate.flatten().unwrap_or(u64::MAX),
                    conns: conns.flatten().unwrap_or(u32::MAX),
                };
                Some((b != NetBudget::NONE).then_some(b))
            }
        };
        let deadline = match (self.deadline, self.on_deadline) {
            (None, None) => None,
            (None | Some(None), Some(_)) => {
                return Err("--on-deadline goes with a --deadline time".into());
            }
            (Some(None), None) => Some(None),
            (Some(Some(ns)), on) => Some(Some((ns, on.unwrap_or(OnDeadline::Suspend)))),
        };
        Ok(Budgets { net, deadline })
    }

    /// The ceiling given, if one is; none opens the deny floor.
    pub fn ceiling(&self, model: Option<Rule>) -> Result<Option<Egress>, String> {
        let model = model.map(|m| Rule { opens: false, ..m });
        (self.ceiling.as_ref())
            .map(|c| c.resolve(model))
            .transpose()
    }

    /// Whether a network budget is given: `run` and `load` then make the
    /// cell with egress `none` and open it once the budget holds (decision
    /// 5 of `add-budgets-v2`).
    pub fn holds_egress(&self) -> bool {
        self.budgets().is_ok_and(|b| matches!(b.net, Some(Some(_))))
    }

    /// The placement to send; `model` is the model endpoint's rule, when
    /// one is known (its ceiling opens nothing).
    pub fn placement(&self, model: Option<Rule>) -> Result<Placement, String> {
        Ok(Placement {
            parent: self.parent.unwrap_or(0),
            label: self.label.clone().unwrap_or_default().into_bytes(),
            limits: self.limits(),
            egress: match &self.egress {
                Some(e) => e.resolve(model)?,
                None => Egress::None,
            },
            ceiling: self.ceiling(model)?,
            on_parent_end: self.on_parent_end.unwrap_or_default(),
            cpus: self.cpus.unwrap_or(0),
            cpu_weight: self.cpu_weight.unwrap_or(0),
            cpu_max: self.cpu_max.unwrap_or(u32::MAX),
        })
    }
}

impl EgressArg {
    /// The policy, with `model` replaced by the model endpoint's rule.
    /// `full` opens nothing of the deny floor, so with an endpoint `--llm`
    /// opens it is a rule for everything beside that one, the first so
    /// that a public destination matches at once (design D2 of
    /// `floor-openings-per-cell`).
    pub fn resolve(&self, model: Option<Rule>) -> Result<Egress, String> {
        if self.full {
            return Ok(match model.filter(|m| m.opens) {
                Some(model) => Egress::Rules(vec![parse_rule("any:0.0.0.0/0:0-65535")?, model]),
                None => Egress::Full,
            });
        }
        let mut rules = self.rules.clone();
        if self.model {
            rules.push(model.ok_or(
                "`--egress model` names the model endpoint: give it with --llm http://HOST:PORT",
            )?);
        }
        Ok(if rules.is_empty() {
            Egress::None
        } else {
            Egress::Rules(rules)
        })
    }
}

/// `None` for `none`, else what `parse` makes of `value`.
fn none_or<T>(value: &str, parse: impl Fn(&str) -> Result<T, String>) -> Result<Option<T>, String> {
    match value {
        "none" => Ok(None),
        v => parse(v).map(Some),
    }
}

/// Adds `value`'s items to an egress policy being given.
fn egress_arg(into: &mut Option<EgressArg>, value: &str) -> Result<(), String> {
    let e = into.get_or_insert_with(EgressArg::default);
    for item in value.split(',') {
        match item {
            "none" => {}
            "full" => e.full = true,
            "model" => e.model = true,
            rule => e.rules.push(parse_rule(rule)?),
        }
    }
    Ok(())
}

/// `[allow:]PROTO:A.B.C.D[/N]:PORT[-PORT]`.
pub fn parse_rule(text: &str) -> Result<Rule, String> {
    let bad = |why: &str| format!("egress rule `{text}`: {why} (PROTO:CIDR:PORTS)");
    let rule = text.strip_prefix("allow:").unwrap_or(text);
    let mut parts = rule.split(':');
    let (Some(proto), Some(net), Some(ports), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad("three parts"));
    };
    let proto = match proto {
        "tcp" => Proto::Tcp,
        "udp" => Proto::Udp,
        "any" => Proto::Any,
        _ => return Err(bad("tcp, udp or any")),
    };
    let (addr, prefix) = net.split_once('/').unwrap_or((net, "32"));
    let addr: std::net::Ipv4Addr = addr.parse().map_err(|_| bad("an IPv4 address"))?;
    let prefix: u8 = prefix
        .parse()
        .ok()
        .filter(|&p| p <= 32)
        .ok_or_else(|| bad("a prefix from 0 to 32"))?;
    let (lo, hi) = ports.split_once('-').unwrap_or((ports, ports));
    let port = |p: &str| p.parse::<u16>().map_err(|_| bad("ports from 0 to 65535"));
    let (lo, hi) = (port(lo)?, port(hi)?);
    if lo > hi {
        return Err(bad("an empty port range"));
    }
    Ok(Rule {
        proto,
        addr: addr.octets(),
        prefix,
        lo,
        hi,
        opens: false,
    })
}

/// The rule that lets a cell reach `endpoint` (`IP:PORT`) over TCP.
pub fn endpoint_rule(endpoint: &str) -> Result<Rule, String> {
    parse_rule(&format!("tcp:{endpoint}"))
}

/// `256M`, `2G`, `64K` or bytes.
pub fn size(text: &str) -> Result<u64, String> {
    let (digits, unit) = match text.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => (&text[..i], c.to_ascii_uppercase()),
        _ => (text, 'B'),
    };
    let shift = match unit {
        'B' => 0,
        'K' => 10,
        'M' => 20,
        'G' => 30,
        _ => return Err(format!("--mem {text}: a size such as 256M or 2G")),
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(1 << shift))
        .ok_or_else(|| format!("--mem {text}: a size such as 256M or 2G"))
}

/// `90s`, `500ms`, `2m` or `24h`, in nanoseconds.
pub fn time(text: &str) -> Result<u64, String> {
    let bad = || format!("--cpu-time {text}: a time such as 90s or 500ms");
    let (digits, ns) = if let Some(d) = text.strip_suffix("ms") {
        (d, 1_000_000)
    } else if let Some(d) = text.strip_suffix('s') {
        (d, 1_000_000_000)
    } else if let Some(d) = text.strip_suffix('m') {
        (d, 60_000_000_000)
    } else if let Some(d) = text.strip_suffix('h') {
        (d, 3_600_000_000_000)
    } else {
        return Err(bad());
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(ns))
        .ok_or_else(bad)
}

/// `2-3,5`: one bit per CPU, CPUs 0 to 63.
pub fn cpu_set(text: &str) -> Result<u64, String> {
    let bad = || format!("--cpus {text}: CPUs from 0 to 63, such as 2-3,5");
    let mut set = 0u64;
    for part in text.split(',') {
        let (lo, hi) = part.split_once('-').unwrap_or((part, part));
        let cpu = |c: &str| c.parse::<u32>().ok().filter(|&c| c < 64).ok_or_else(bad);
        let (lo, hi) = (cpu(lo)?, cpu(hi)?);
        if lo > hi {
            return Err(bad());
        }
        for c in lo..=hi {
            set |= 1 << c;
        }
    }
    Ok(set)
}

/// `1.5` CPUs, in thousandths.
pub fn cpu_max(text: &str) -> Result<u32, String> {
    text.parse::<f64>()
        .ok()
        .filter(|c| *c > 0.0 && *c <= 4_000_000.0)
        .map(|c| (c * 1000.0).round() as u32)
        .filter(|&m| m > 0)
        .ok_or_else(|| format!("--cpu-max {text}: a number of CPUs, such as 1.5"))
}

/// An egress policy for people.
pub fn show_egress(e: &Egress) -> String {
    match e {
        Egress::None => "none".into(),
        Egress::Full => "full".into(),
        Egress::Rules(rules) => rules
            .iter()
            .map(|r| {
                let proto = match r.proto {
                    Proto::Tcp => "tcp",
                    Proto::Udp => "udp",
                    Proto::Any => "any",
                };
                let [a, b, c, d] = r.addr;
                let ports = if r.lo == r.hi {
                    r.lo.to_string()
                } else {
                    format!("{}-{}", r.lo, r.hi)
                };
                let opens = if r.opens {
                    " (opens the deny floor)"
                } else {
                    ""
                };
                format!("{proto}:{a}.{b}.{c}.{d}/{}:{ports}{opens}", r.prefix)
            })
            .collect::<Vec<_>>()
            .join(","),
    }
}

/// Limits for people: the bounded ones.
pub fn show_limits(l: &Limits) -> String {
    let mut out = Vec::new();
    if l.memory != u64::MAX {
        out.push(if l.memory >= 1 << 30 && l.memory.is_multiple_of(1 << 30) {
            format!("mem {}G", l.memory >> 30)
        } else {
            format!("mem {}M", l.memory >> 20)
        });
    }
    if l.cpu_ns != u64::MAX {
        out.push(format!("cpu {}s", l.cpu_ns / 1_000_000_000));
    }
    if l.sockets != u32::MAX {
        out.push(format!("{} sockets", l.sockets));
    }
    if l.cells != u32::MAX {
        out.push(format!("{} cells", l.cells));
    }
    if out.is_empty() {
        "unlimited".into()
    } else {
        out.join(", ")
    }
}

/// [`show_limits`] of a cell without a memory limit, under the rule for
/// those (change `finite-default-limits`).
fn default_memory(l: &Limits) -> String {
    let default = "mem up to 75% of free (default)";
    let others = Limits {
        memory: u64::MAX,
        ..*l
    };
    if others == Limits::NONE {
        return default.into();
    }
    format!("{default}, {}", show_limits(&others))
}

/// A module policy file, `rhizo run --modules FILE` (design D3 of
/// `add-cell-modules`): a `[budget]` table (`children`, `memory`, `cpu`
/// and `sockets`; `cpu` unlimited if absent, the others 0), `approver`
/// (`parent`, the default, or `host`) at the top or in `[budget]`, and an
/// `[[allow]]` table per entry: `module`, `version` (a prefix; any if
/// absent), caps `memory`, `cpu` and `sockets` (none if absent), `ask =
/// true`, `egress = "granted"` and `unsigned = true`. Sizes are written
/// as `--mem` takes them, times as `--cpu-time`; comments start with `#`.
pub fn parse_policy(text: &str) -> Result<Modules, String> {
    use rhizo_control::cell::Allow;
    let mut m = Modules {
        cpu_ns: u64::MAX,
        ..Modules::default()
    };
    let mut table = "";
    for (n, line) in text.lines().enumerate() {
        let at = |why: String| format!("line {}: {why}", n + 1);
        let line = match line.find('#') {
            // A `#` inside a string is no comment.
            Some(i) if line[..i].matches('"').count() % 2 == 0 => &line[..i],
            _ => line,
        }
        .trim();
        match line {
            "" => continue,
            "[budget]" => table = "budget",
            "[[allow]]" => {
                if m.entries.len() == 64 {
                    return Err(at("more than 64 entries".into()));
                }
                table = "allow";
                m.entries.push(Allow {
                    memory: u64::MAX,
                    cpu_ns: u64::MAX,
                    sockets: u32::MAX,
                    ..Allow::default()
                });
            }
            _ if line.starts_with('[') => return Err(at(format!("unknown table `{line}`"))),
            _ => {
                let (key, value) = line
                    .split_once('=')
                    .map(|(k, v)| (k.trim(), v.trim()))
                    .ok_or_else(|| at(format!("expected KEY = VALUE, not `{line}`")))?;
                let text = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(value);
                let int = || {
                    text.parse::<u32>()
                        .map_err(|_| at(format!("{key}: a number, not `{value}`")))
                };
                let yes = || match value {
                    "true" => Ok(true),
                    "false" => Ok(false),
                    _ => Err(at(format!("{key}: true or false, not `{value}`"))),
                };
                let size = || size(text).map_err(|_| at(format!("{key}: a size such as 256M")));
                let cpu = || time(text).map_err(|_| at(format!("{key}: a time such as 90s")));
                match (table, key) {
                    ("" | "budget", "approver") => {
                        m.host = match text {
                            "host" => true,
                            "parent" => false,
                            _ => {
                                return Err(at(format!("approver: parent or host, not `{value}`")));
                            }
                        }
                    }
                    ("budget", "children") => m.children = int()?,
                    ("budget", "memory") => m.memory = size()?,
                    ("budget", "cpu") => m.cpu_ns = cpu()?,
                    ("budget", "sockets") => m.sockets = int()?,
                    ("allow", key) => {
                        let e = m.entries.last_mut().expect("an entry");
                        let flag = |e: &mut Allow, bit: u8, on: bool| {
                            e.flags = if on { e.flags | bit } else { e.flags & !bit };
                        };
                        match key {
                            "module" => e.module = text.as_bytes().to_vec(),
                            "version" => e.version = text.as_bytes().to_vec(),
                            "memory" => e.memory = size()?,
                            "cpu" => e.cpu_ns = cpu()?,
                            "sockets" => e.sockets = int()?,
                            "ask" => flag(e, allow::ASK, yes()?),
                            "unsigned" => flag(e, allow::UNSIGNED, yes()?),
                            "egress" if text == "granted" => flag(e, allow::EGRESS_GRANTED, true),
                            "egress" => {
                                return Err(at(format!("egress: only \"granted\", not `{value}`")));
                            }
                            _ => return Err(at(format!("unknown key `{key}` in [[allow]]"))),
                        }
                    }
                    _ => return Err(at(format!("unknown key `{key}`"))),
                }
            }
        }
    }
    if let Some(i) = m.entries.iter().position(|e| e.module.is_empty()) {
        return Err(format!("entry {} has no `module`", i + 1));
    }
    Ok(m)
}

/// A module policy as `rhizo ps --tree` shows it under its cell: its
/// entries (`ask`, `egress granted` and `unsigned` marked), budget and
/// approver; `delegated` on a module child, whose parent gave it the
/// policy (design D3a of `add-cell-modules`).
pub fn show_modules(m: &Modules, delegated: bool) -> String {
    let entries: Vec<String> = m
        .entries
        .iter()
        .map(|e| {
            let mut out = crate::shown(&e.module);
            if !e.version.is_empty() {
                out += &format!(" {}", crate::shown(&e.version));
            }
            for (bit, mark) in [
                (allow::ASK, "ask"),
                (allow::EGRESS_GRANTED, "egress granted"),
                (allow::UNSIGNED, "unsigned"),
            ] {
                if e.flags & bit != 0 {
                    out += &format!(" ({mark})");
                }
            }
            out
        })
        .collect();
    let budget = Limits {
        memory: m.memory,
        cpu_ns: m.cpu_ns,
        sockets: m.sockets,
        cells: u32::MAX,
    };
    format!(
        "{}modules {}; {} children, {}, approver {}",
        if delegated { "delegated " } else { "" },
        if entries.is_empty() {
            "none".into()
        } else {
            entries.join(", ")
        },
        m.children,
        show_limits(&budget),
        if m.host { "host" } else { "parent" },
    )
}

/// The rows of `rhizo ps --tree`: each cell after its parent, indented
/// under it, its module policy if it holds one on a row of its own below
/// it, then the cells outside the tree (ended, or loaded and not yet
/// resumed). `state` describes a cell's state.
/// `ports` is what the row of a cell ends with.
pub fn tree_rows(
    cells: &[CellInfo],
    leave_free: bool,
    state: impl Fn(&CellInfo) -> String,
    ports: impl Fn(u32) -> String,
) -> Vec<String> {
    let known: HashMap<u32, &CellInfo> = cells.iter().map(|c| (c.id, c)).collect();
    let mut children: HashMap<u32, Vec<&CellInfo>> = HashMap::new();
    let mut roots = Vec::new();
    for c in cells {
        match &c.tree {
            Some(t) if t.parent != 0 && known.contains_key(&t.parent) => {
                children.entry(t.parent).or_default().push(c)
            }
            Some(_) => roots.push(c),
            None => {}
        }
    }
    let mut rows = vec![format!(
        "{:<10} {:<22} {:<10} {:<10} {:<24} LIMITS",
        "ID", "STATE", "IMAGE", "LABEL", "EGRESS"
    )];
    // Each once: a list read in parts may have two cells that name each
    // other as parents, which no root leads to.
    let mut shown = HashSet::new();
    let rest = cells.iter().filter(|c| c.tree.is_some());
    let tops = roots.into_iter().chain(rest);
    let mut tops = tops.map(|c| (c, 0));
    let mut stack: Vec<(&CellInfo, usize)> = Vec::new();
    while let Some((c, depth)) = stack.pop().or_else(|| tops.next()) {
        if !shown.insert(c.id) {
            continue;
        }
        let t = c.tree.as_ref().expect("in the tree");
        let id = format!("{}{}", "  ".repeat(depth), c.id);
        rows.push(format!(
            "{id:<10} {:<22} {:<10} {:<10} {:<24} {}{}",
            state(c),
            crate::shown(&c.image),
            crate::shown(&t.label),
            show_egress(&t.egress),
            match leave_free && t.limits.memory == u64::MAX {
                true => default_memory(&t.limits),
                false => show_limits(&t.limits),
            },
            ports(c.id)
        ));
        if let Some(m) = &t.modules {
            rows.push(format!(
                "{}  {}",
                "  ".repeat(depth),
                show_modules(m, t.module)
            ));
        }
        if let Some(kids) = children.get(&c.id) {
            stack.extend(kids.iter().rev().map(|&k| (k, depth + 1)));
        }
    }
    for c in cells.iter().filter(|c| c.tree.is_none()) {
        rows.push(format!(
            "{:<10} {:<22} {}{}",
            c.id,
            state(c),
            crate::shown(&c.image),
            ports(c.id)
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhizo_control::cell::Allow;
    use rhizo_control::{State, TreeInfo};

    fn place(words: &str) -> Result<Place, String> {
        let mut p = Place::default();
        let w: Vec<&str> = words.split_whitespace().collect();
        for pair in w.chunks(2) {
            assert!(p.option(pair[0], pair[1])?, "{}", pair[0]);
        }
        Ok(p)
    }

    #[test]
    fn placement_options_parse() {
        let p = place(
            "--parent 3 --label tools --egress model --mem 256M --cells 4 \
             --on-parent-end promote --cpus 2-3,5 --cpu-weight 250 --cpu-max 1.5 \
             --cpu-time 90s --sockets 8",
        )
        .unwrap();
        let model = endpoint_rule("10.0.2.2:8080").unwrap();
        let placement = p.placement(Some(model)).unwrap();
        assert_eq!(
            placement,
            Placement {
                parent: 3,
                label: b"tools".to_vec(),
                limits: Limits {
                    memory: 256 << 20,
                    cpu_ns: 90_000_000_000,
                    sockets: 8,
                    cells: 4,
                },
                egress: Egress::Rules(vec![Rule {
                    proto: Proto::Tcp,
                    addr: [10, 0, 2, 2],
                    prefix: 32,
                    lo: 8080,
                    hi: 8080,
                    opens: false,
                }]),
                ceiling: None,
                on_parent_end: OnParentEnd::Promote,
                cpus: 0b10_1100,
                cpu_weight: 250,
                cpu_max: 1500,
            }
        );
        // No option: version 3's root, egress `none`.
        assert!(Place::default().is_default());
        assert_eq!(Place::default().placement(None).unwrap(), Placement::root());
        assert!(!p.is_default());
        assert!(!Place::default().option("--detach", "x").unwrap());
    }

    /// Design D7 of `add-budgets-v2`: the flags make the `limits` record;
    /// a part of the budget not given has no limit, both `none` remove
    /// it, and the action is `suspend` unless given.
    #[test]
    fn budget_options_parse() {
        let b = |w: &str| place(w).and_then(|p| p.budgets());
        let net = |bps, conns| Some(Some(NetBudget { bps, conns }));
        assert_eq!(b(""), Ok(Budgets::NONE));
        assert_eq!(
            b("--net-rate 10M --net-conns 4 --deadline 10m"),
            Ok(Budgets {
                net: net(10 << 20, 4),
                deadline: Some(Some((600_000_000_000, OnDeadline::Suspend))),
            })
        );
        assert_eq!(
            b("--net-rate 256K --deadline 1s --on-deadline kill"),
            Ok(Budgets {
                net: net(256 << 10, u32::MAX),
                deadline: Some(Some((1_000_000_000, OnDeadline::Kill))),
            })
        );
        let none = Budgets {
            net: Some(None),
            deadline: Some(None),
        };
        assert_eq!(
            b("--net-rate none --net-conns none --deadline none"),
            Ok(none)
        );
        assert!(b("--on-deadline kill").is_err(), "an action without a time");
        assert!(b("--deadline none --on-deadline kill").is_err());
        assert!(place("--net-rate fast").is_err());
        assert!(place("--deadline 3").is_err());
        assert!(place("--on-deadline later").is_err());
        assert!(place("--net-rate 1M").unwrap().holds_egress());
        assert!(
            !place("--deadline 1s").unwrap().holds_egress(),
            "a deadline alone"
        );
        assert!(!place("--net-rate none").unwrap().holds_egress());
    }

    #[test]
    fn egress_policies_parse() {
        let e = |text: &str| {
            let mut into = None;
            egress_arg(&mut into, text).map(|()| into.unwrap().resolve(None))
        };
        assert_eq!(e("none"), Ok(Ok(Egress::None)));
        assert_eq!(e("full"), Ok(Ok(Egress::Full)));
        assert_eq!(
            e("allow:tcp:140.82.112.0/20:443,udp:10.0.0.1:53-54"),
            Ok(Ok(Egress::Rules(vec![
                Rule {
                    proto: Proto::Tcp,
                    addr: [140, 82, 112, 0],
                    prefix: 20,
                    lo: 443,
                    hi: 443,
                    opens: false,
                },
                Rule {
                    proto: Proto::Udp,
                    addr: [10, 0, 0, 1],
                    prefix: 32,
                    lo: 53,
                    hi: 54,
                    opens: false,
                },
            ])))
        );
        // With an endpoint `--llm` opens: `full` is everything beside it,
        // and no ceiling opens it.
        let rules = |t: &[&str]| t.iter().map(|t| parse_rule(t).unwrap()).collect::<Vec<_>>();
        let model = Rule {
            opens: true,
            ..endpoint_rule("10.0.2.2:8080").unwrap()
        };
        for (egress, ceiling) in [("full", "full"), ("full,model", "model")] {
            let p = place(&format!("--egress {egress} --ceiling {ceiling}")).unwrap();
            let sent = p.placement(Some(model)).unwrap();
            let mut both = rules(&["any:0.0.0.0/0:0-65535", "tcp:10.0.2.2:8080"]);
            both[1].opens = true;
            assert_eq!(sent.egress, Egress::Rules(both));
            assert_eq!(
                show_egress(&sent.egress),
                "any:0.0.0.0/0:0-65535,tcp:10.0.2.2/32:8080 (opens the deny floor)"
            );
            let bound = match ceiling {
                "full" => Egress::Full,
                _ => Egress::Rules(rules(&["tcp:10.0.2.2:8080"])),
            };
            assert_eq!(sent.ceiling, Some(bound));
        }
        // `model` needs the model endpoint.
        assert!(e("model").unwrap().is_err());
        for bad in [
            "tcp:1.2.3.4",
            "tcp:1.2.3.4/33:80",
            "sctp:1.2.3.4:80",
            "tcp:1.2.3:80",
            "tcp:1.2.3.4:90-80",
            "tcp:1.2.3.4:70000",
        ] {
            assert!(e(bad).is_err(), "{bad}");
        }
        assert_eq!(
            show_egress(
                &e("tcp:140.82.112.0/20:443,any:10.0.0.0/8:1-1024")
                    .unwrap()
                    .unwrap()
            ),
            "tcp:140.82.112.0/20:443,any:10.0.0.0/8:1-1024"
        );
    }

    #[test]
    fn sizes_times_and_sets_parse() {
        assert_eq!(size("256M"), Ok(256 << 20));
        assert_eq!(size("2g"), Ok(2 << 30));
        assert_eq!(size("4096"), Ok(4096));
        assert!(size("2T").is_err() && size("x").is_err() && size("99999999999G").is_err());
        assert_eq!(time("500ms"), Ok(500_000_000));
        assert_eq!(time("2m"), Ok(120_000_000_000));
        assert!(time("5").is_err());
        assert_eq!(cpu_set("0,2-3"), Ok(0b1101));
        assert!(cpu_set("64").is_err() && cpu_set("3-2").is_err());
        assert_eq!(cpu_max("0.5"), Ok(500));
        assert!(cpu_max("0").is_err() && cpu_max("-1").is_err());
        assert!(place("--cpu-weight 0").is_err());
        assert!(place("--on-parent-end orphan").is_err());
    }

    /// The spec's small tree (`control-plane`, tree under control): two
    /// helpers indented under their agent with their egress and limits.
    #[test]
    fn ps_tree_indents_children_under_their_parent() {
        let cell = |id, parent, label: &str, egress, limits| CellInfo {
            id,
            image: b"idle".to_vec(),
            state: State::Running,
            tree: Some(TreeInfo {
                parent,
                root: 1,
                label: label.as_bytes().to_vec(),
                limits,
                egress,
                module: false,
                modules: None,
            }),
        };
        let model = Egress::Rules(vec![endpoint_rule("10.0.2.2:8080").unwrap()]);
        let small = Limits {
            memory: 64 << 20,
            sockets: 4,
            cells: 0,
            ..Limits::NONE
        };
        let cells = [
            cell(
                1,
                0,
                "agent",
                model,
                Limits {
                    memory: 2 << 30,
                    cells: 4,
                    ..Limits::NONE
                },
            ),
            cell(5, 0, "", Egress::None, Limits::NONE),
            cell(2, 1, "tools", Egress::None, small),
            cell(3, 1, "search", Egress::None, small),
            CellInfo {
                id: 4,
                image: b"loaded".to_vec(),
                state: State::Suspended { bytes: 4096 },
                tree: None,
            },
        ];
        let rows = tree_rows(&cells, false, |_| "running".into(), |_| String::new());
        let ids: Vec<&str> = rows[1..]
            .iter()
            .map(|r| r.split("  ").next().unwrap())
            .collect();
        assert!(rows[1].starts_with("1 "), "{rows:?}");
        assert!(rows[1].contains("tcp:10.0.2.2/32:8080") && rows[1].contains("mem 2G, 4 cells"));
        assert!(
            rows[2].starts_with("  2 ") && rows[2].contains("tools"),
            "{rows:?}"
        );
        assert!(rows[2].contains("none") && rows[2].contains("mem 64M, 4 sockets, 0 cells"));
        assert!(
            rows[3].starts_with("  3 ") && rows[3].contains("search"),
            "{rows:?}"
        );
        assert!(
            rows[4].starts_with("5 ") && rows[4].contains("unlimited"),
            "{rows:?}"
        );
        assert!(
            rows[5].starts_with("4 ") && rows[5].contains("loaded"),
            "{rows:?}"
        );
        assert_eq!(ids.len(), 5);
        // Under the rule for cells without a memory limit, theirs is shown.
        let ruled = tree_rows(&cells, true, |_| "running".into(), |_| String::new());
        assert!(
            ruled[4].ends_with(" mem up to 75% of free (default)"),
            "{ruled:?}"
        );
        assert_eq!((&ruled[..4], &ruled[5..]), (&rows[..4], &rows[5..]));
    }

    /// Cells a list read in parts shows as each other's parents, moved
    /// between two parts, and one whose parent is gone are each shown, once.
    #[test]
    fn ps_tree_shows_each_cell_once() {
        let cell = |id, parent| CellInfo {
            id,
            image: b"idle".to_vec(),
            state: State::Running,
            tree: Some(TreeInfo {
                parent,
                root: 1,
                label: Vec::new(),
                limits: Limits::NONE,
                egress: Egress::None,
                module: false,
                modules: None,
            }),
        };
        let cells = [cell(1, 0), cell(2, 3), cell(3, 2), cell(5, 99)];
        let rows = tree_rows(&cells, false, |_| "running".into(), |_| String::new());
        let first = |r: &String| r.split_whitespace().next().map(String::from);
        let ids: Vec<_> = rows[1..].iter().filter_map(first).collect();
        assert_eq!(ids, ["1", "5", "2", "3"], "{rows:?}");
    }

    /// A label cannot end its row and forge the next one.
    #[test]
    fn a_label_stays_in_its_row() {
        let cell = CellInfo {
            id: 1,
            image: b"idle".to_vec(),
            state: State::Running,
            tree: Some(TreeInfo {
                parent: 0,
                root: 1,
                label: b"a\r\n7 \x1b[8m\xe2\x80\xae".to_vec(),
                limits: Limits::NONE,
                egress: Egress::None,
                module: false,
                modules: None,
            }),
        };
        let rows = tree_rows(&[cell], false, |_| "running".into(), |_| String::new());
        assert!(
            rows[1].contains(r"a\u{d}\u{a}7 \u{1b}[8m\u{202e}"),
            "{rows:?}"
        );
    }

    /// Spec `cell-modules`, "Delegation is visible": a module holding a
    /// delegated policy shows its entries and budget on a row below it,
    /// marked delegated; its agent's own policy shows too, unmarked.
    #[test]
    fn ps_tree_shows_delegated_policies() {
        let entry = |module: &str, version: &str, flags| Allow {
            module: module.as_bytes().to_vec(),
            version: version.as_bytes().to_vec(),
            memory: u64::MAX,
            cpu_ns: u64::MAX,
            sockets: u32::MAX,
            flags,
        };
        let policy = |children, mib: u64, entries| Modules {
            children,
            memory: mib << 20,
            cpu_ns: u64::MAX,
            sockets: 4,
            host: false,
            entries,
        };
        let cell = |id, parent, label: &str, module, modules| CellInfo {
            id,
            image: b"asker".to_vec(),
            state: State::Running,
            tree: Some(TreeInfo {
                parent,
                root: 1,
                label: label.as_bytes().to_vec(),
                limits: Limits::NONE,
                egress: Egress::None,
                module,
                modules,
            }),
        };
        let agent = policy(
            4,
            32,
            vec![entry("coder", "", 0), entry("requests", "", allow::ASK)],
        );
        let coder = policy(2, 8, vec![entry("python", "3", 0), entry("numpy", "", 0)]);
        let cells = [
            cell(1, 0, "agent", false, Some(Box::new(agent))),
            cell(2, 1, "coder", true, Some(Box::new(coder))),
            cell(3, 2, "py", true, None),
        ];
        let rows = tree_rows(&cells, false, |_| "running".into(), |_| String::new());
        assert_eq!(
            rows[2],
            "  modules coder, requests (ask); 4 children, mem 32M, 4 sockets, approver parent",
            "{rows:?}"
        );
        assert!(rows[3].starts_with("  2 "), "{rows:?}");
        assert_eq!(
            rows[4],
            "    delegated modules python 3, numpy; 2 children, mem 8M, 4 sockets, approver parent"
        );
        assert!(rows[5].starts_with("    3 "), "{rows:?}");
        assert_eq!(rows.len(), 6, "{rows:?}");
    }

    /// Design D3's policy file, as `run --modules` reads it.
    #[test]
    fn policy_files_are_read() {
        let text = r#"
# Budget for all modules together.
[budget]
children = 4          # modules alive at once
memory   = "768M"
cpu      = "10m"
sockets  = 16

approver = "host"

[[allow]]
module  = "python"
version = "3.13"
[[allow]]
module  = "numpy"
version = "2"
memory  = "256M"
[[allow]]
module  = "requests"
ask     = true
[[allow]]
module  = "net"
egress  = "granted"
unsigned = true
"#;
        let m = parse_policy(text).unwrap();
        assert_eq!(
            (m.children, m.memory, m.cpu_ns, m.sockets, m.host),
            (4, 768 << 20, 600_000_000_000, 16, true)
        );
        let names: Vec<&[u8]> = m.entries.iter().map(|e| &e.module[..]).collect();
        assert_eq!(names, [&b"python"[..], b"numpy", b"requests", b"net"]);
        assert_eq!(m.entries[0].version, b"3.13");
        assert_eq!(m.entries[0].memory, u64::MAX, "no cap");
        assert_eq!(m.entries[1].memory, 256 << 20);
        assert_eq!(m.entries[2].flags, allow::ASK);
        assert_eq!(m.entries[3].flags, allow::EGRESS_GRANTED | allow::UNSIGNED);
        let empty = parse_policy("").unwrap();
        assert_eq!(
            (empty.children, empty.cpu_ns, empty.host),
            (0, u64::MAX, false)
        );
        assert!(empty.entries.is_empty());
        for (bad, why) in [
            ("[budget]\nchildren = many", "line 2: children: a number"),
            ("[budget]\nmemory = \"lots\"", "a size"),
            ("approver = \"agent\"", "parent or host"),
            (
                "[[allow]]\nmodule = \"x\"\negress = \"full\"",
                "only \"granted\"",
            ),
            ("[[allow]]\nask = yes\nmodule = \"x\"", "true or false"),
            ("[[allow]]\nversion = \"1\"", "entry 1 has no `module`"),
            ("[limits]", "unknown table"),
            ("colour = \"red\"", "unknown key"),
            ("module", "expected KEY = VALUE"),
        ] {
            let e = parse_policy(bad).unwrap_err();
            assert!(e.contains(why), "{bad:?}: {e}");
        }
        let many = "[[allow]]\nmodule = \"m\"\n".repeat(65);
        assert!(parse_policy(&many).unwrap_err().contains("more than 64"));
    }
}
