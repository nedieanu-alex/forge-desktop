pub const AGENT: &str = "forgeseo";
const LINES_MAX: usize = 20_000;
const RULES_MAX: usize = 500;
const PATTERN_MAX: usize = 512;
const MATCH_STEPS_MAX: usize = 20_000;
const SITEMAPS_MAX: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RobotsRule {
    allow: bool,
    pattern: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Robots {
    rules: Vec<RobotsRule>,
    sitemaps: Vec<String>,
    disallow_all: bool,
}

#[derive(Default)]
struct Group {
    agents: Vec<String>,
    rules: Vec<RobotsRule>,
}

impl Robots {
    pub fn parse(text: &str) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        let mut sitemaps = Vec::new();
        let mut open_agents = false;
        for raw in text.lines().take(LINES_MAX) {
            let line = raw.split('#').next().unwrap_or_default().trim();
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key.as_str() {
                "user-agent" => {
                    if !open_agents {
                        groups.push(Group::default());
                        open_agents = true;
                    }
                    if let Some(group) = groups.last_mut() {
                        group.agents.push(value.to_ascii_lowercase());
                    }
                }
                "allow" | "disallow" => {
                    open_agents = false;
                    let Some(group) = groups.last_mut() else {
                        continue;
                    };
                    if value.is_empty()
                        || value.len() > PATTERN_MAX
                        || group.rules.len() >= RULES_MAX
                    {
                        continue;
                    }
                    group.rules.push(RobotsRule {
                        allow: key == "allow",
                        pattern: value.to_owned(),
                    });
                }
                "sitemap" if sitemaps.len() < SITEMAPS_MAX && !value.is_empty() => {
                    sitemaps.push(value.to_owned());
                }
                _ => {}
            }
        }
        let ours: Vec<&Group> = groups
            .iter()
            .filter(|group| group.agents.iter().any(|agent| agent == AGENT))
            .collect();
        let chosen = if ours.is_empty() {
            groups
                .iter()
                .filter(|group| group.agents.iter().any(|agent| agent == "*"))
                .collect()
        } else {
            ours
        };
        Robots {
            rules: chosen
                .into_iter()
                .flat_map(|group| group.rules.iter().cloned())
                .collect(),
            sitemaps,
            disallow_all: false,
        }
    }

    pub fn disallow_all() -> Self {
        Robots {
            disallow_all: true,
            ..Robots::default()
        }
    }

    pub fn allows(&self, path: &str) -> bool {
        if path == "/robots.txt" {
            return true;
        }
        if self.disallow_all {
            return false;
        }
        let mut best: Option<(usize, bool)> = None;
        for rule in &self.rules {
            if !matches(&rule.pattern, path) {
                continue;
            }
            let length = rule.pattern.len();
            best = match best {
                Some((len, allow)) if len > length || (len == length && allow) => {
                    Some((len, allow))
                }
                _ => Some((length, rule.allow)),
            };
        }
        best.is_none_or(|(_, allow)| allow)
    }

    pub fn sitemaps(&self) -> Vec<String> {
        self.sitemaps.clone()
    }
}

fn matches(pattern: &str, path: &str) -> bool {
    let (pattern, anchored) = match pattern.strip_suffix('$') {
        Some(rest) => (rest, true),
        None => (pattern, false),
    };
    let pat = pattern.as_bytes();
    let text = path.as_bytes();
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    for _ in 0..MATCH_STEPS_MAX {
        if p == pat.len() && (!anchored || t == text.len()) {
            return true;
        }
        if p < pat.len() && pat[p] == b'*' {
            star = Some((p, t));
            p += 1;
            continue;
        }
        if p < pat.len() && t < text.len() && pat[p] == text[t] {
            p += 1;
            t += 1;
            continue;
        }
        match star {
            Some((star_p, star_t)) if star_t < text.len() => {
                star = Some((star_p, star_t + 1));
                p = star_p + 1;
                t = star_t + 1;
            }
            _ => return false,
        }
    }
    true
}
