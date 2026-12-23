use std::collections::HashSet;
use std::sync::LazyLock;

use super::catalogue::{Catalogue, DynamicLine, FindKind, FindLine, catalogue, query_words};
use super::spec::Class;

pub const CLOSEST_LINES: usize = 8;
const FEW_EXACT: usize = 3;
const CLOSEST_BESIDE_EXACT: usize = 3;

const NAMED_SHARE: f64 = 1.0 / 3.0;
const HELP_SHARE: f64 = 0.5;
const NEAR_BEST: f64 = 0.6;
const NEAR_EXACT: f64 = 0.75;

const IN_ID: f64 = 3.0;
const MEANS_ID: f64 = 2.5;
const IN_FEATURE: f64 = 2.0;
const MEANS_WORD: f64 = 2.0;
const IN_HELP: f64 = 1.2;
const MEANS_HELP: f64 = 0.7;
const PART_OF_ID: f64 = 1.0;
const SAME_FORM: f64 = 0.3;

const PEOPLE_ONLY: f64 = 0.7;
const UNASKED_EVENT: f64 = 0.6;
const ASKED_EVENT: f64 = 1.3;

const EVENT_WORDS: [&str; 4] = ["wait", "when", "until", "notify"];

const UNDOING: [&str; 4] = ["undo", "revert", "cancel", "reset"];

const ONLY_WITH: [(&str, &str); 2] = [("session.goal.clear", "goal"), ("plugin.restart", "plugin")];

const MEANS: &[(&str, &[&str])] = &[
    ("add", &["install", "save", "create"]),
    ("agent", &["session", "head", "team"]),
    ("api", &["vault"]),
    ("approve", &["approvals", "approval"]),
    ("automation", &["workflow"]),
    ("back", &["session.rewind", "restore"]),
    ("bigger", &["settings.set", "settings.search"]),
    ("bug", &["finding", "note"]),
    (
        "cancel",
        &[
            "stop",
            "interrupt",
            "planner.card.stop",
            "session.interrupt",
        ],
    ),
    ("change", &["repo.diff", "repo.status", "repo.log"]),
    ("chat", &["session"]),
    ("check", &["audit", "verify"]),
    ("claude", &["engine", "session.configure"]),
    (
        "clear",
        &["session.compact", "repo.discard", "terminal.close"],
    ),
    ("code", &["index"]),
    ("codex", &["engine", "session.configure"]),
    ("color", &["theme", "settings.set"]),
    ("colour", &["theme", "settings.set"]),
    ("compare", &["repo.diff", "artifact.history"]),
    ("connect", &["add", "install", "remote.pair"]),
    ("context", &["session.compact"]),
    ("conversation", &["session"]),
    ("cost", &["plan.usage", "usage.agents"]),
    ("daily", &["workflow.draft", "workflow.save"]),
    ("dark", &["theme", "settings.set"]),
    ("deck", &["artifact.create", "artifact"]),
    ("defined", &["symbols"]),
    ("definition", &["symbols"]),
    ("delete", &["remove"]),
    ("design", &["artifact"]),
    ("dev", &["terminal.run"]),
    ("disk", &["installs", "install.remove"]),
    ("doing", &["sessions", "session.transcript", "team.list"]),
    ("download", &["install"]),
    ("error", &["terminal.output", "doctor", "crash.reports"]),
    ("every", &["workflow.draft", "workflow.save"]),
    ("file", &["editor", "index.view"]),
    ("finish", &["session.turn.ended", "ended"]),
    ("font", &["settings.set", "settings.search"]),
    ("forget", &["session.compact"]),
    ("function", &["symbols"]),
    ("github", &["push"]),
    ("give", &["handoff", "send"]),
    ("helper", &["session.create", "head", "team"]),
    ("hydra", &["pair", "session.configure"]),
    ("image", &["artifact.render", "artifact.export"]),
    ("install", &["add", "save"]),
    ("job", &["workflow"]),
    ("key", &["vault"]),
    ("left", &["usage.limits"]),
    ("light", &["theme", "settings.set"]),
    ("make", &["create"]),
    ("memory", &["ledger"]),
    ("message", &["send"]),
    ("mockup", &["artifact"]),
    ("model", &["session.configure"]),
    ("morning", &["workflow.draft", "workflow.save"]),
    ("new", &["create"]),
    ("note", &["planner.card.brief"]),
    ("notify", &["settings.set", "session.turn.ended"]),
    ("open", &["show"]),
    ("page", &["browser"]),
    ("password", &["vault"]),
    ("phone", &["remote"]),
    ("poster", &["artifact.create", "artifact"]),
    ("picture", &["artifact.render", "artifact.export"]),
    ("preference", &["settings.set", "settings.search"]),
    ("print", &["output"]),
    (
        "problem",
        &["finding", "findings", "verify.run", "verify.runs"],
    ),
    ("record", &["add"]),
    ("remember", &["ledger"]),
    ("remove", &["delete"]),
    ("rename", &["session.update"]),
    (
        "reset",
        &[
            "repo.discard",
            "session.rewind",
            "session.compact",
            "settings.set",
        ],
    ),
    ("restart", &["terminal.run", "terminal.close"]),
    (
        "revert",
        &["session.rewind", "repo.discard", "artifact.undo", "discard"],
    ),
    ("schedule", &["workflow.draft", "workflow.save"]),
    ("scheme", &["theme"]),
    ("search", &["index.view", "index.symbols"]),
    ("secret", &["vault"]),
    ("see", &["panel.state", "repo.diff", "repo.status"]),
    ("shell", &["terminal"]),
    ("site", &["seo"]),
    ("skill", &["pack"]),
    ("slide", &["artifact.create", "artifact"]),
    ("slow", &["doctor", "bench"]),
    ("space", &["installs", "install.remove"]),
    ("start", &["create", "run"]),
    ("stop", &["interrupt"]),
    ("switch", &["configure"]),
    ("task", &["planner", "planner.cards"]),
    ("team", &["pair"]),
    ("test", &["verify"]),
    ("theme", &["settings.set"]),
    ("token", &["usage"]),
    ("undo", &["session.rewind", "discard"]),
    ("waiting", &["approvals", "session.question"]),
    ("web", &["browser"]),
    ("website", &["seo", "site", "browser"]),
    ("who", &["repo.log", "artifact.history"]),
    ("write", &["save", "create"]),
];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Found {
    pub lines: Vec<DynamicLine>,
    pub exact: usize,
}

struct Terms {
    id: Vec<String>,
    feature: Vec<String>,
    help: Vec<String>,
}

impl Terms {
    fn of(id: &str, feature: &str, help: &str) -> Self {
        Terms {
            id: stems(id),
            feature: stems(feature),
            help: stems(help),
        }
    }

    fn says(&self, stem: &str) -> bool {
        [&self.id, &self.feature, &self.help]
            .iter()
            .any(|words| words.iter().any(|word| word == stem))
    }
}

static TERMS: LazyLock<Vec<(DynamicLine, Terms)>> = LazyLock::new(|| {
    catalogue()
        .find(None, None)
        .iter()
        .map(|line| {
            (
                DynamicLine::from(line),
                Terms::of(line.id, line.feature, line.help),
            )
        })
        .collect()
});

impl From<&FindLine> for DynamicLine {
    fn from(line: &FindLine) -> Self {
        DynamicLine {
            kind: line.kind,
            id: line.id.to_owned(),
            feature: line.feature.to_owned(),
            signature: line.signature.clone(),
            output: line.output.to_owned(),
            class: line.class,
            help: line.help.to_owned(),
        }
    }
}

struct Word {
    text: String,
    stem: String,
    ids: Vec<&'static str>,
    means: Vec<String>,
    weight: f64,
}

struct Hit {
    score: f64,
    named: bool,
    share: f64,
}

impl Word {
    fn new(text: String) -> Self {
        let stem = stem(&text);
        let mut word = Word {
            ids: ids_meant(&text),
            means: meant(&stem)
                .filter(|target| !is_known_id(target))
                .map(self::stem)
                .collect(),
            text,
            stem,
            weight: 0.0,
        };
        let said = TERMS.iter().filter(|(_, t)| t.says(&word.stem)).count();
        let known = if said > 0 {
            said
        } else {
            TERMS
                .iter()
                .filter(|(line, terms)| word.match_in(&line.id, terms).0 > 0.0)
                .count()
        };
        word.weight = (TERMS.len() as f64 / known.max(1) as f64).ln().max(0.1);
        word
    }

    fn match_in(&self, id: &str, terms: &Terms) -> (f64, bool) {
        let has = |words: &[String], stem: &String| words.contains(stem);
        let means = |words: &[String]| self.means.iter().any(|stem| has(words, stem));
        if has(&terms.id, &self.stem) {
            (IN_ID, true)
        } else if self.ids.contains(&id) {
            (MEANS_ID, true)
        } else if has(&terms.feature, &self.stem) {
            (IN_FEATURE, true)
        } else if means(&terms.id) || means(&terms.feature) {
            (MEANS_WORD, true)
        } else if has(&terms.help, &self.stem) {
            (IN_HELP, false)
        } else if means(&terms.help) {
            (MEANS_HELP, false)
        } else if id.contains(self.text.as_str()) {
            (PART_OF_ID, false)
        } else {
            (0.0, false)
        }
    }
}

fn fits(words: &[Word], line: &DynamicLine, terms: &Terms) -> bool {
    let named = |noun: &str| words.iter().any(|word| word.stem == stem(noun));
    if ONLY_WITH
        .iter()
        .any(|(id, noun)| *id == line.id && !named(noun))
    {
        return false;
    }
    line.kind != FindKind::Do
        || words
            .iter()
            .filter(|word| UNDOING.iter().any(|said| stem(said) == word.stem))
            .all(|word| word.match_in(&line.id, terms).0 > 0.0)
}

fn weigh(words: &[Word], asks_for_event: bool, line: &DynamicLine, terms: &Terms) -> Hit {
    let mut hit = Hit {
        score: 0.0,
        named: false,
        share: 0.0,
    };
    let mut total = 0.0;
    for word in words {
        let (quality, named) = word.match_in(&line.id, terms);
        total += word.weight;
        hit.score += quality * word.weight;
        hit.named |= named;
        if quality > 0.0 {
            hit.share += word.weight;
        }
    }
    hit.share /= total.max(f64::MIN_POSITIVE);
    let covered = terms
        .id
        .iter()
        .filter(|part| words.iter().any(|word| word.stem == **part))
        .count();
    hit.score += covered as f64 / terms.id.len().max(1) as f64;
    if words
        .iter()
        .any(|word| line.id.rsplit('.').next() == Some(word.text.as_str()))
    {
        hit.score += SAME_FORM;
    }
    if line.kind == FindKind::Wait {
        hit.score *= if asks_for_event {
            ASKED_EVENT
        } else {
            UNASKED_EVENT
        };
    }
    if line.class == Some(Class::Admin) {
        hit.score *= PEOPLE_ONLY;
    }
    hit
}

impl Catalogue {
    pub fn search(
        &self,
        query: Option<&str>,
        feature: Option<&str>,
        more: &[DynamicLine],
    ) -> Found {
        let all: Vec<DynamicLine> = self
            .find(query, feature)
            .iter()
            .map(DynamicLine::from)
            .chain(more.iter().cloned())
            .collect();
        let Some(query) = query else {
            let exact = all.len();
            return Found { lines: all, exact };
        };
        let mut words: Vec<Word> = Vec::new();
        for part in query_words(query).iter().flat_map(|word| parts(word)) {
            let word = Word::new(part);
            if words.iter().all(|known| known.stem != word.stem) {
                words.push(word);
            }
        }
        let asks_for_event = query
            .to_lowercase()
            .split_whitespace()
            .any(|word| EVENT_WORDS.contains(&word));
        let mut ranked: Vec<(f64, DynamicLine)> = all
            .into_iter()
            .map(|line| {
                let terms = Terms::of(&line.id, &line.feature, &line.help);
                (weigh(&words, asks_for_event, &line, &terms).score, line)
            })
            .collect();
        ranked.sort_by(|(a, _), (b, _)| b.total_cmp(a));
        let exact = ranked.len();
        let room = match exact {
            0 => CLOSEST_LINES,
            1..FEW_EXACT if words.len() > 1 && !is_known_id(query.trim()) => CLOSEST_BESIDE_EXACT,
            _ => 0,
        };
        if room > 0 {
            let floor = ranked.first().map_or(0.0, |(score, _)| score * NEAR_EXACT);
            let taken: HashSet<&str> = ranked.iter().map(|(_, line)| line.id.as_str()).collect();
            let mut near: Vec<(f64, &DynamicLine)> = TERMS
                .iter()
                .filter(|(line, _)| feature.is_none_or(|f| line.feature == f))
                .filter(|(line, _)| !taken.contains(line.id.as_str()))
                .filter(|(line, terms)| fits(&words, line, terms))
                .map(|(line, terms)| (weigh(&words, asks_for_event, line, terms), line))
                .filter(|(hit, _)| {
                    hit.share > if hit.named { NAMED_SHARE } else { HELP_SHARE }
                        && hit.score >= floor
                })
                .map(|(hit, line)| (hit.score, line))
                .collect();
            near.sort_by(|(a, _), (b, _)| b.total_cmp(a));
            let best = near.first().map_or(0.0, |(score, _)| *score);
            let near: Vec<(f64, DynamicLine)> = near
                .into_iter()
                .take(room)
                .filter(|(score, _)| *score >= best * NEAR_BEST)
                .map(|(score, line)| (score, line.clone()))
                .collect();
            ranked.extend(near);
        }
        Found {
            lines: ranked.into_iter().map(|(_, line)| line).collect(),
            exact,
        }
    }
}

fn is_known_id(text: &str) -> bool {
    let cat = catalogue();
    cat.resources.iter().any(|r| r.id == text)
        || cat.actions.iter().any(|a| a.id == text)
        || cat.events.iter().any(|e| e.topic == text)
}

fn meant(stem: &str) -> impl Iterator<Item = &'static str> {
    MEANS
        .iter()
        .filter(move |(said, _)| self::stem(said) == stem)
        .flat_map(|(_, targets)| targets.iter().copied())
}

pub(super) fn ids_meant(word: &str) -> Vec<&'static str> {
    meant(&stem(word))
        .filter(|target| is_known_id(target))
        .collect()
}

fn parts(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

fn stems(text: &str) -> Vec<String> {
    parts(text).iter().map(|part| stem(part)).collect()
}

pub fn stem(word: &str) -> String {
    let word = word.to_lowercase();
    if !word.is_ascii() || word.len() < 3 {
        return word;
    }
    let single = if let Some(base) = word.strip_suffix("ies").filter(|b| b.len() > 1) {
        format!("{base}y")
    } else if let Some(base) = word.strip_suffix("es").filter(|b| {
        b.len() > 2
            && ["s", "x", "z", "ch", "sh"]
                .iter()
                .any(|end| b.ends_with(end))
    }) {
        base.to_owned()
    } else if let Some(base) = word
        .strip_suffix('s')
        .filter(|b| b.len() > 2 && !b.ends_with(['s', 'u', 'i', 'a']))
    {
        base.to_owned()
    } else {
        word
    };
    if single == "setting" {
        return single;
    }
    let verb = ["ing", "ed"]
        .iter()
        .find_map(|end| single.strip_suffix(end))
        .filter(|base| base.len() > 1 && base.contains(['a', 'e', 'i', 'o', 'u', 'y']));
    let base = match verb {
        Some(base) => {
            let mut letters = base.chars().rev();
            let doubled = letters
                .next()
                .is_some_and(|last| Some(last) == letters.next() && !"lsz".contains(last));
            if doubled && base.len() > 3 {
                &base[..base.len() - 1]
            } else {
                base
            }
        }
        None => &single,
    };
    match base.strip_suffix('e') {
        Some(short) if short.len() > 1 => short.to_owned(),
        _ => base.to_owned(),
    }
}
