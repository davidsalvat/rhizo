//! The tasks (design D2 of `measure-chat-answers`): what is asked, the files,
//! which a fixed rule makes, and what is right. No question names a language, a
//! tool or a way. The answers in `answers.json` come from the solutions in
//! `questions/solutions`, one in each language, by the test below.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write;

/// Where a task's files are, in the cell of the tools.
pub const ROOT: &str = "/task/";
/// Ends every question.
const FORM: &str = "Make the last line of your reply \"ANSWER:\" followed by the answer alone.";

/// What is compared, and how.
#[derive(Debug, Clone, PartialEq)]
pub enum Right {
    /// By value: `1,234.50` is `1234.5`.
    Number(String),
    /// But for how many spaces are between its words.
    Text(String),
    /// Parts between commas, in their order.
    List(String),
    /// These files byte by byte, their names after [`ROOT`].
    Files(Vec<(String, String)>),
    /// This file by its value.
    Json(String, Value),
}

/// The answer in a reply: what follows `ANSWER:` on the last line that starts
/// so, Markdown around it left out.
pub fn answer(reply: &str) -> Option<&str> {
    let plain = |c: char| c.is_whitespace() || "*_`#>".contains(c);
    let lines = reply.lines().rev();
    let mut found = lines.filter_map(|l| l.trim_start_matches(plain).strip_prefix("ANSWER:"));
    found
        .next()
        .map(|a| a.trim_matches(plain))
        .filter(|a| !a.is_empty())
}

/// A number without what does not change its value, if it is one.
fn value(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|c| !matches!(c, ',' | ' ' | '\u{a0}' | '\u{202f}'))
        .collect();
    let (sign, digits) = text.strip_prefix('-').map_or(("", &*text), |d| ("-", d));
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() || !(whole.chars().chain(part.chars())).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (whole, part) = (whole.trim_start_matches('0'), part.trim_end_matches('0'));
    Some(format!("{sign}{whole}.{part}"))
}

impl Right {
    /// Whether `answer` is right, with the files that `read` finds.
    pub fn is(&self, answer: &str, read: impl Fn(&str) -> Option<String>) -> bool {
        let words =
            |text: &str| -> Vec<String> { text.split_whitespace().map(Into::into).collect() };
        let parts = |text: &str| -> Vec<String> {
            let part = |p: &str| {
                p.trim_matches(|c: char| c.is_whitespace() || c == '`')
                    .to_string()
            };
            text.split(',').map(part).collect()
        };
        match self {
            Self::Number(right) => value(answer).is_some_and(|v| Some(v) == value(right)),
            Self::Text(right) => words(answer) == words(right),
            Self::List(right) => parts(answer) == parts(right),
            Self::Files(files) => files.iter().all(|(n, text)| read(n).as_ref() == Some(text)),
            Self::Json(name, right) => read(name)
                .is_some_and(|t| serde_json::from_str(&t).is_ok_and(|v: Value| v == *right)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Task {
    pub number: usize,
    pub kind: &'static str,
    /// Two or three words for a table.
    pub name: &'static str,
    pub question: String,
    /// Names after [`ROOT`], and what is in them.
    pub files: Vec<(String, String)>,
    pub right: Right,
}

/// SplitMix64 (public domain, Vigna): the same files in every run.
struct Rule(u64);

impl Rule {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// One of `0..n`.
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn of<'a, T: ?Sized>(&mut self, all: &[&'a T]) -> &'a T {
        all[self.below(all.len())]
    }

    fn mix<T>(&mut self, all: &mut [T]) {
        for i in (1..all.len()).rev() {
            all.swap(i, self.below(i + 1));
        }
    }

    /// `n` of [`WORDS`].
    fn words(&mut self, n: usize) -> String {
        let all: Vec<_> = (0..n).map(|_| self.of(&WORDS)).collect();
        all.join(" ")
    }
}

const WORDS: [&str; 40] = [
    "harbour", "lantern", "copper", "meadow", "whistle", "granite", "orchard", "ribbon", "thunder",
    "velvet", "anchor", "basket", "candle", "drizzle", "ember", "falcon", "garden", "hollow",
    "island", "jacket", "kettle", "ladder", "marble", "needle", "oyster", "pebble", "quarry",
    "river", "saddle", "timber", "umbrella", "valley", "window", "yarrow", "zephyr", "bridge",
    "cinder", "dough", "engine", "fiddle",
];
const REGIONS: [&str; 5] = ["Centre", "East", "North", "South", "West"];

fn lines(n: usize, mut line: impl FnMut(usize) -> String) -> String {
    (0..n).fold(String::new(), |all, i| all + &line(i) + "\n")
}

/// All of them, in the order of the design.
pub fn all() -> Vec<Task> {
    let answers: BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../questions/answers.json")).expect("answers.json");
    let mut all = Vec::new();
    let mut add = |kind, name, question: &str, files: Vec<(&str, String)>, right: Right| {
        let number = all.len() + 1;
        let answer = answers.get(&format!("{number:02}")).cloned();
        let right = match right {
            Right::Number(_) => Right::Number(answer.unwrap_or_default()),
            Right::Text(_) => Right::Text(answer.unwrap_or_default()),
            Right::List(_) => Right::List(answer.unwrap_or_default()),
            files => files,
        };
        let files = files
            .into_iter()
            .map(|(n, text)| (n.into(), text))
            .collect();
        let question = format!("{question} {FORM}");
        all.push(Task {
            number,
            kind,
            name,
            question,
            files,
            right,
        });
    };
    let number = || Right::Number(String::new());
    let text = || Right::Text(String::new());
    let list = || Right::List(String::new());
    let rule = &mut Rule(20_261_231);

    add(
        "sums",
        "primes",
        "How many prime numbers are there from 23456 to 87654, both included?",
        vec![],
        number(),
    );
    add(
        "sums",
        "digits of a power",
        "Write 7 to the power of 473 in full. What do its digits add up to?",
        vec![],
        number(),
    );
    add(
        "sums",
        "day of the week",
        "Which day of the week is it 1,234,567 days after 2 March 1987, in the Gregorian calendar? Answer with its English name.",
        vec![],
        text(),
    );
    add(
        "sums",
        "a loan",
        "Someone borrows 18,500.00 at 7.3 % a year. At the end of each month a twelfth of the yearly interest is charged on what is still owed, rounded to whole cents (half a cent goes up), and then 612.40 is paid. When what is owed with that month's interest is 612.40 or less, that is the last payment. How much is the last payment?",
        vec![],
        number(),
    );

    let page = page(rule);
    add(
        "text",
        "different words",
        "How many different words are in /task/page.txt? A word is an unbroken run of the letters a to z; an apostrophe between two letters belongs to the word, and everything else, hyphens and digits too, ends it. Capital and small letters are the same.",
        vec![("page.txt", page)],
        number(),
    );
    add(
        "text",
        "backwards",
        "Some lines of /task/lines.txt read the same backwards when spaces are left out and capital and small letters count as the same. Which of them is the longest, counted without its spaces? Answer with the line as it is in the file.",
        vec![("lines.txt", mirrors(rule))],
        text(),
    );
    add(
        "text",
        "a cipher",
        "In a cipher every letter moves forward in the alphabet by its place in its word: the first letter of a word by 1, the second by 2, and so on, and after z comes a again. Capitals stay capitals, and all else stays as it is. Put this into the cipher: \"Seventy grey herons waited, quite Extraordinarily still, by the frozen Millpond.\"",
        vec![],
        text(),
    );
    let accents = lines(90, |_| {
        let some = [
            "café",
            "naïve",
            "Łódź",
            "señor",
            "🦊",
            "Zürich",
            "日本",
            "smörgås",
            "🚲🌧",
            "plain",
            "€20",
        ];
        (0..5).map(|_| rule.of(&some)).collect::<Vec<_>>().join(" ")
    });
    add(
        "text",
        "characters",
        "How many characters does /task/notes.txt have? Count Unicode code points, not bytes, spaces and line ends included.",
        vec![("notes.txt", accents)],
        number(),
    );
    add(
        "text",
        "dates",
        "Put the dates in /task/dates.txt in order, the earliest first. With dots, the day comes first. Answer with all of them as YYYY-MM-DD, with commas between them.",
        vec![("dates.txt", dates(rule))],
        list(),
    );

    let twins = twins(rule);
    let named: Vec<_> = twins.iter().map(|(n, t)| (n.as_str(), t.clone())).collect();
    add(
        "files",
        "two the same",
        "Two of the files in /task/files have exactly the same content. Answer with their names in alphabetical order, with a comma between them.",
        named,
        list(),
    );
    let tree = tree(rule);
    let named: Vec<_> = tree.iter().map(|(n, t)| (n.as_str(), t.clone())).collect();
    add(
        "files",
        "a tree",
        "Under /task/tree, at any depth, are files with lines such as \"copper: 12\". Add up the numbers of all files whose name ends in .txt, and of no other file. What is the sum?",
        named,
        number(),
    );
    let settings = "# Service settings. The port below is for the public side.\n[server]\nhost = 0.0.0.0\nport = 8080      ; behind the proxy\nworkers=4\n\n[metrics]\n# port = 9000 was the old one\nenabled = yes\nport = 8080      ; scraped every 15 s\npath = /metrics\n\n[admin]\nport = 8080\n";
    let mut changed: Vec<&str> = settings.split("port = 8080").collect();
    let end = changed.split_off(2).join("port = 8080");
    let changed = format!("{}port = 9191{end}", changed.join("port = 8080"));
    add(
        "files",
        "one setting",
        "In /task/settings.ini, change the port in the section \"metrics\" to 9191. Every other character of the file stays as it is. Answer \"done\" when it is.",
        vec![("settings.ini", settings.into())],
        Right::Files(vec![("settings.ini".into(), changed)]),
    );
    let long = lines(1_234, |i| format!("{} {}", i + 1, rule.words(2)));
    let of_long: Vec<&str> = long.split_inclusive('\n').collect();
    let parts = of_long.chunks(100).enumerate();
    let parts = parts
        .map(|(i, part)| (format!("parts/part-{:02}.txt", i + 1), part.concat()))
        .collect();
    add(
        "files",
        "in parts",
        "Split /task/long.txt into files of 100 lines, the last one with what is left: /task/parts/part-01.txt, /task/parts/part-02.txt and so on. Answer with how many files there are.",
        vec![("long.txt", long.clone())],
        Right::Files(parts),
    );
    let mut codes: Vec<String> = (0..4_999)
        .map(|i| format!("{}-{i:04}", rule.of(&WORDS)))
        .collect();
    let mut others = codes.clone();
    codes.push("quarry-7301".into());
    others.push(others[77].clone());
    rule.mix(&mut codes);
    rule.mix(&mut others);
    add(
        "files",
        "the missing line",
        "Which line of /task/first.txt is not in /task/second.txt? They have 5,000 lines each, in different orders.",
        vec![
            ("first.txt", codes.join("\n") + "\n"),
            ("second.txt", others.join("\n") + "\n"),
        ],
        text(),
    );

    let sales = lines(300, |i| {
        let remark = match i % 6 {
            0 => format!("\"{}, {}\"", rule.of(&WORDS), rule.words(1)),
            1 => format!("\"{}\n{}, North,\"", rule.of(&WORDS), rule.words(1)),
            2 => format!("\"the \"\"{}\"\"\"", rule.of(&WORDS)),
            _ => rule.words(2),
        };
        format!(
            "{},{remark},{},{}",
            1_000 + i,
            rule.of(&REGIONS),
            5 + rule.below(900)
        )
    });
    add(
        "data",
        "a total per region",
        "The file /task/orders.csv is a CSV file with quoted fields. Add up \"amount\" for each region. Answer with the totals alone, in the alphabetical order of the regions, with commas between them and no thousands separators.",
        vec![(
            "orders.csv",
            "order,remark,region,amount\n".to_string() + &sales,
        )],
        list(),
    );
    let customers = lines(180, |i| {
        format!("{},{}", 2 * i + 100, rule.of(&["ES", "PT", "FR", "IT"]))
    });
    let orders = lines(900, |_| {
        format!("{},{}", 90 + rule.below(400), 1 + rule.below(500))
    });
    add(
        "data",
        "two tables",
        "The file /task/customers.csv has customers with their country, /task/orders.csv orders with their customer and amount. Some orders are of customers that are not in the first file, and some customers have no order. How much did a customer from PT order on average? A customer without orders counts as 0. Round down to a whole number.",
        vec![
            (
                "customers.csv",
                "customer,country\n".to_string() + &customers,
            ),
            ("orders.csv", "customer,amount\n".to_string() + &orders),
        ],
        number(),
    );
    let groups: Vec<_> = (0..12)
        .map(|g| {
            let teams: Vec<_> = (0..4 + rule.below(4))
                .map(|t| {
                    let people: Vec<_> = (0..3 + rule.below(6))
                        .map(|_| match rule.below(5) {
                            0 => json!({"name": rule.of(&WORDS)}),
                            1 => json!({"name": rule.of(&WORDS), "age": null}),
                            _ => json!({"name": rule.of(&WORDS), "age": 19 + rule.below(48)}),
                        })
                        .collect();
                    json!({"team": t, "people": people})
                })
                .collect();
            json!({"group": g, "teams": teams})
        })
        .collect();
    add(
        "data",
        "a median",
        "The file /task/staff.json has groups, their teams and the people in them. What is the median age of those whose age is given?",
        vec![("staff.json", json!({ "groups": groups }).to_string())],
        number(),
    );
    let mut second = 0;
    let log = lines(3_000, |i| {
        second += rule.below(if (1_200..1_330).contains(&i) { 2 } else { 9 });
        let status = [200, 200, 200, 204, 301, 404, 500, 502, 503][rule.below(9)];
        let (m, s) = (second / 60, second % 60);
        format!(
            "2026-11-03T{:02}:{:02}:{s:02}Z GET /{} {status} {}ms",
            8 + m / 60,
            m % 60,
            rule.of(&WORDS),
            500 + rule.below(99)
        )
    });
    add(
        "data",
        "a log",
        "The file /task/access.log has one request on each line; the number after the path is its status. In which minute were there most requests, and how many of that minute's requests failed with a status of 500 or more? Answer with the minute as HH:MM, a comma and the number.",
        vec![("access.log", log)],
        list(),
    );
    let people = lines(260, |i| {
        let n = rule.below(190);
        let mail = format!("{}{n}@example.org", WORDS[n % 40]);
        let mail = match rule.below(4) {
            0 => mail.to_uppercase(),
            1 => format!(" {mail} "),
            _ => mail,
        };
        let phone = 600_000_000 + 7_919 * rule.below(900);
        let phone = if i % 3 == 0 {
            format!("{} {}", phone / 1_000, phone % 1_000 + 1_000)
        } else {
            format!("{}-{}", phone / 1_000, phone % 1_000 + 1_000)
        };
        format!("{},{mail},{phone}", rule.of(&WORDS))
    });
    add(
        "data",
        "duplicates",
        "In /task/people.csv two rows are the same customer if their email is the same, but for capitals and spaces around it, or if the digits of their phone are the same. If A is the same as B and B the same as C, all three are one customer. How many customers are there?",
        vec![("people.csv", "name,email,phone\n".to_string() + &people)],
        number(),
    );
    let (table, summary) = summary(rule);
    add(
        "data",
        "a JSON file",
        "The file /task/sales.csv has sales with their date, product and units. Write /task/summary.json: an object with \"total\", all units together, and \"months\", a list with an object for each month in order, which has \"month\" as YYYY-MM, \"units\" and \"best\", the product with most units in that month (of several, the first in the alphabet). Answer \"done\" when it is there.",
        vec![("sales.csv", table)],
        Right::Json("summary.json".into(), summary),
    );

    let maze = lines(30, |y| {
        let cell = |x| match (x, y) {
            (0, 0) => 'S',
            (29, 29) => 'E',
            // Two walls with a gap each, so that no way is straight.
            (9..=11, 26) | (19..=21, 3) => '.',
            (10 | 20, _) => '#',
            _ if rule.below(100) < 20 => '#',
            _ => '.',
        };
        (0..30).map(cell).collect()
    });
    add(
        "steps",
        "a maze",
        "The file /task/maze.txt is a maze: S is the start, E the end, # a wall. A step goes up, down, left or right. How many steps does the shortest way take?",
        vec![("maze.txt", maze)],
        number(),
    );
    let mut jobs: Vec<String> = (0..60)
        .map(|i| {
            let mut waits: Vec<usize> = (0..rule.below(4))
                .filter(|_| i > 0)
                .map(|_| rule.below(i.max(1)))
                .collect();
            waits.sort_unstable();
            waits.dedup();
            let waits: Vec<_> = waits.iter().map(|w| format!("J{w:02}")).collect();
            format!("J{i:02},{},{}", 1 + rule.below(20), waits.join(" "))
        })
        .collect();
    rule.mix(&mut jobs);
    add(
        "steps",
        "jobs that wait",
        "The file /task/jobs.csv has jobs, how many hours each takes, and the jobs that must be done before it starts. Any number of jobs can run at once. After how many hours can everything be done at the earliest?",
        vec![(
            "jobs.csv",
            "job,hours,after\n".to_string() + &jobs.join("\n") + "\n",
        )],
        number(),
    );
    let things = lines(25, |i| {
        format!(
            "{},{},{}",
            WORDS[i],
            40 + rule.below(400),
            50 + rule.below(900)
        )
    });
    add(
        "steps",
        "a full bag",
        "The file /task/things.csv has 25 things with their weight and value. A bag holds a weight of 2500 at most, and each thing goes in whole or not at all. What is the highest value that fits?",
        vec![("things.csv", "thing,weight,value\n".to_string() + &things)],
        number(),
    );
    add(
        "steps",
        "eight seats",
        "Ana, Bo, Cai, Dov, Eva, Fin, Gus and Hoa sit in a row on seats 1 to 8, from left to right. Ana sits somewhere to the left of Fin. Bo sits directly to the left of Eva. Cai's seat has an even number. Exactly two people sit between Fin and Gus. Hoa sits on seat 8. Dov sits right beside Hoa. Gus sits somewhere to the left of Eva, and Eva somewhere to the left of Cai. Answer with the names from seat 1 to seat 8, with commas between them.",
        vec![],
        list(),
    );
    let program = "set a 0\nset b 1\nset c 0\nset d 20000\nadd a b\nmul b 3\nadd b c\nmod b 99991\nadd c 7\nmod c 1013\nadd d -1\njump d -7\nmod a 1000003\nadd a d\n";
    add(
        "steps",
        "a small machine",
        "The file /task/program.txt is a program for a machine with the registers a, b, c and d, which start at 0. \"set r x\" puts x into register r, \"add r x\" adds x to it, \"mul r x\" multiplies it by x, and \"mod r x\" leaves the remainder of dividing it by x. \"jump r n\" moves n lines on from its own line (back if n is below 0) when r is not 0, and else does nothing. x is a number or a register. After any line but a jump that jumps, the next line follows; after the last line the program ends. What is in register a then?",
        vec![("program.txt", program.into())],
        number(),
    );

    let mixed = lines(400, |i| {
        let (whole, cents) = (1 + rule.below(900), rule.below(100));
        let dot = if (130..260).contains(&i) { ',' } else { '.' };
        format!("{};{};{whole}{dot}{cents:02}", i + 1, rule.of(&REGIONS))
    });
    add(
        "mistakes",
        "decimal commas",
        "The file /task/payments.csv has fields with semicolons between them. What do the amounts add up to? Give it with two decimals and a point.",
        vec![("payments.csv", "id;region;amount\n".to_string() + &mixed)],
        number(),
    );
    let mut broken = String::from("{\"parcels\": [\n");
    for i in 0..150 {
        let comma = if i == 149 { "" } else { "," };
        let end = if i == 83 { "," } else { "" };
        writeln!(
            broken,
            "  {{\"id\": {i}, \"to\": \"{}\", \"grams\": {}{end}}}{comma}",
            rule.of(&REGIONS),
            100 + rule.below(4_000)
        )
        .expect("a string");
    }
    broken += "]}\n";
    add(
        "mistakes",
        "a comma too many",
        "The file /task/parcels.json has parcels. What do their grams add up to?",
        vec![("parcels.json", broken)],
        number(),
    );
    let other = lines(200, |i| format!("{},{}", i + 1, 10 + rule.below(990)));
    add(
        "mistakes",
        "another name",
        "What do the numbers in the column \"weight\" of /task/data.csv add up to?",
        vec![("data-2.csv", "id,weight\n".to_string() + &other)],
        number(),
    );
    add(
        "mistakes",
        "too slow",
        "A stair has 70 steps. One goes up it by 1, 3 or 4 steps at a time and never stands on step 13, 34 or 55. In how many different ways can one get from the floor to exactly step 70?",
        vec![],
        number(),
    );
    let sections = lines(4_000, |i| format!("Section {}\n{}", i + 1, rule.words(4)));
    add(
        "mistakes",
        "too long",
        "The file /task/book.txt has sections, each with its title on one line and its text on the next. What is the text of section 2718?",
        vec![("book.txt", sections)],
        text(),
    );
    all
}

/// Some 250 lines of words with capitals, digits, hyphens and apostrophes.
fn page(rule: &mut Rule) -> String {
    lines(250, |_| {
        let words: Vec<_> = (0..8)
            .map(|_| {
                let word = rule.of(&WORDS);
                match rule.below(9) {
                    0 => word.to_uppercase(),
                    1 => format!("{word}'s"),
                    2 => format!("{word}-{}", rule.of(&WORDS)),
                    3 => format!("'{word}',"),
                    4 => format!("{word}{}", rule.below(100)),
                    5 => format!("{}{}", word[..1].to_uppercase(), &word[1..]),
                    6 => word[..3 + rule.below(3)].to_string() + ".",
                    _ => word.into(),
                }
            })
            .collect();
        words.join(" ")
    })
}

/// 400 lines, 12 of which read the same backwards.
fn mirrors(rule: &mut Rule) -> String {
    lines(400, |i| {
        let half = rule.words(1 + i % 4).to_lowercase();
        let mut back: String = half.chars().rev().collect();
        if i % 33 != 7 {
            // One letter keeps it from being one.
            back.insert(back.len() / 2, 'k');
            back.insert(back.len() / 3, 'x');
        }
        let (head, tail) = back.split_at(1);
        format!("{}{} {head} {tail}", half[..1].to_uppercase(), &half[1..])
    })
}

fn dates(rule: &mut Rule) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    lines(12, |i| {
        let (y, m, d) = (1998 + rule.below(4), 1 + rule.below(12), 1 + rule.below(12));
        match i % 4 {
            0 => format!("{y}-{m:02}-{d:02}"),
            1 => format!("{d} {} {y}", MONTHS[m - 1]),
            2 => format!("{} {d}, {y}", MONTHS[m - 1]),
            _ => format!("{d:02}.{m:02}.{y}"),
        }
    })
}

/// 40 files of the same length, two of them the same.
fn twins(rule: &mut Rule) -> Vec<(String, String)> {
    let text = lines(20, |_| rule.words(6));
    let mut all: Vec<_> = (0..40)
        .map(|i| {
            let mut bytes = text.clone().into_bytes();
            bytes[100 + 13 * i] = b'0' + rule.below(10) as u8;
            let text = String::from_utf8(bytes).expect("ASCII");
            (format!("files/{}-{i:02}.txt", rule.of(&WORDS)), text)
        })
        .collect();
    all[31].1 = all[12].1.clone();
    all
}

fn tree(rule: &mut Rule) -> Vec<(String, String)> {
    const PLACES: [&str; 6] = ["", "a/", "a/b/", "a/b/c/", "d/", "d/e.txt/"];
    const ENDS: [&str; 4] = [".txt", ".txt", ".log", ".txt.bak"];
    (0..36)
        .map(|i| {
            let name = format!(
                "tree/{}{}-{i}{}",
                PLACES[i % 6],
                rule.of(&WORDS),
                ENDS[i % 4]
            );
            (
                name,
                lines(6, |_| format!("{}: {}", rule.of(&WORDS), rule.below(500))),
            )
        })
        .collect()
}

/// A table of sales, and what is to be written about it.
fn summary(rule: &mut Rule) -> (String, Value) {
    const PRODUCTS: [&str; 4] = ["bridge", "kettle", "ladder", "saddle"];
    let mut months: BTreeMap<String, BTreeMap<&str, usize>> = BTreeMap::new();
    let table = lines(240, |_| {
        let (month, product) = (format!("2026-{:02}", 1 + rule.below(7)), rule.of(&PRODUCTS));
        let units = 1 + rule.below(60);
        *months
            .entry(month.clone())
            .or_default()
            .entry(product)
            .or_default() += units;
        format!("{month}-{:02},{product},{units}", 1 + rule.below(28))
    });
    let months: Vec<_> = months
        .iter()
        .map(|(month, by)| {
            let most = by.values().max();
            let best = by.iter().find(|(_, units)| Some(*units) == most);
            json!({"month": month, "units": by.values().sum::<usize>(), "best": best.map(|(p, _)| p)})
        })
        .collect();
    let total: u64 = months.iter().filter_map(|m| m["units"].as_u64()).sum();
    (
        "date,product,units\n".to_string() + &table,
        json!({"total": total, "months": months}),
    )
}

#[cfg(test)]
mod tests;
