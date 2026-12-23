use serde_json::{Value, json};

use super::{
    CURSOR, SITE, bad, clean, cursor_of, fit, fit_crawled, more_hint, plural, refused, reply_of,
    seo, site_of,
};
use crate::engine::EngineKind;
use crate::ipc::{Reply, Request};
use crate::ipc_seo::{
    DEEP_PAGE_SIZE, DeepDiff, DeepEvent, DeepFindingInput, DeepFindingRow, DeepHandIn, DeepId,
    DeepPart, DeepReport, DeepRow, DeepSeverity, DeepView, PartState, SeoCall, SeoReply,
};
use crate::surface::catalogue::{age, int_param, read_outcome, str_of, unexpected_reply};
use crate::surface::error::{SurfaceError, SurfaceErrorCode};
use crate::surface::fence::{CRAWLED_SOURCE, fence_untrusted};
use crate::surface::schema::{Prop, Schema, Ty};
use crate::surface::sessions::target_id;
use crate::surface::spec::{
    ActOutcome, ActionSpec, BindCtx, Class, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope,
    Undo,
};
use crate::{Event, ProjectId};

pub const SEO_PAGE: &str = "seo.page";
pub const SEO_DEEP: &str = "seo.deep";
pub const SEO_DEEP_COMPARE: &str = "seo.deep.compare";
pub const SEO_DEEP_RUN: &str = "seo.deep.run";
pub const SEO_DEEP_STOP: &str = "seo.deep.stop";
pub const SEO_DEEP_SUBMIT: &str = "seo.deep.submit";
pub const SEO_DEEP_CHANGED: &str = "seo.deep.changed";
pub const SEO_DEEP_FINISHED: &str = "seo.deep.finished";

const ADDRESS: Prop = Prop {
    name: "address",
    ty: Ty::Str { max_len: 2_048 },
    required: true,
    help: "a path like /services, or a full address on the site",
};

const VIEW: Prop = Prop {
    name: "view",
    ty: Ty::Enum(&["head", "text", "images", "html"]),
    required: false,
    help: "default head",
};

const PARTS: &[&str] = &[
    "technical",
    "content",
    "schema",
    "speed",
    "images",
    "ai-search",
    "sitemap",
    "intent",
];

const DEEP: Prop = Prop {
    name: "deep",
    ty: Ty::Int {
        min: 1,
        max: 1_000_000_000,
    },
    required: false,
    help: "deep audit id; default the latest one",
};

const WITH: Prop = Prop {
    name: "with",
    ty: Ty::Int {
        min: 1,
        max: 1_000_000_000,
    },
    required: false,
    help: "the earlier deep audit to compare with; default the one before",
};

const PART: Prop = Prop {
    name: "part",
    ty: Ty::Enum(PARTS),
    required: false,
    help: "only findings of this part",
};

const SEVERITY: Prop = Prop {
    name: "severity",
    ty: Ty::Enum(&["high", "medium", "low"]),
    required: false,
    help: "only this severity",
};

const PROJECT: Prop = Prop {
    name: "project",
    ty: Ty::Int {
        min: 1,
        max: 1_000_000_000,
    },
    required: false,
    help: "project the specialists run in, for a monitor only site; default yours",
};

const ENGINE: Prop = Prop {
    name: "engine",
    ty: Ty::Str { max_len: 32 },
    required: false,
    help: "engine id like claude or codex; default the one `seo.deep` names",
};

const MODEL: Prop = Prop {
    name: "model",
    ty: Ty::Str { max_len: 64 },
    required: false,
    help: "model id; default the one `seo.deep` names",
};

const HAND_DEEP: Prop = Prop {
    required: true,
    help: "the deep audit number in your task",
    ..DEEP
};

const HAND_PART: Prop = Prop {
    required: true,
    help: "your part, as your task names it",
    ..PART
};

const CHECKED: Prop = Prop {
    name: "checked",
    ty: Ty::Bool,
    required: true,
    help: "false when your part could not be checked; then give `reason`",
};

const REASON: Prop = Prop {
    name: "reason",
    ty: Ty::Str { max_len: 400 },
    required: false,
    help: "why the part could not be checked",
};

const SUMMARY: Prop = Prop {
    name: "summary",
    ty: Ty::Str { max_len: 1_200 },
    required: false,
    help: "two or three plain sentences about your part",
};

const PAGES_CHECKED: Prop = Prop {
    name: "pages_checked",
    ty: Ty::Int { min: 0, max: 5_000 },
    required: false,
    help: "how many pages you looked at; needed when checked",
};

const FINDINGS: Prop = Prop {
    name: "findings",
    ty: Ty::ObjList { max_items: 20 },
    required: false,
    help: "objects {title, detail, proof, urls: [address], severity: high|medium|low, site_wide?}",
};

pub static RESOURCES: [ResourceSpec; 3] = [
    ResourceSpec {
        id: SEO_PAGE,
        feature: super::FEATURE,
        help: "a live page, for audit specialists",
        label: "Read a page",
        scope: Scope::Site,
        params: Schema {
            props: &[SITE, ADDRESS, VIEW, CURSOR],
        },
        fields: &["url", "status", "part", "next", "reads_left"],
        bind: bind_page,
        render: render_page,
    },
    ResourceSpec {
        id: SEO_DEEP,
        feature: super::FEATURE,
        help: "a site's deep audits and findings",
        label: "Show a deep audit",
        scope: Scope::Site,
        params: Schema {
            props: &[SITE, DEEP, PART, SEVERITY, CURSOR],
        },
        fields: &["site", "plan", "runs", "report"],
        bind: bind_deep,
        render: render_deep,
    },
    ResourceSpec {
        id: SEO_DEEP_COMPARE,
        feature: super::FEATURE,
        help: "what changed between deep audits",
        label: "Compare deep audits",
        scope: Scope::Site,
        params: Schema {
            props: &[SITE, DEEP, WITH],
        },
        fields: &[
            "now", "before", "parts", "fresh", "fixed", "still", "unknown",
        ],
        bind: bind_compare,
        render: render_compare,
    },
];

pub static ACTIONS: [ActionSpec; 3] = [
    ActionSpec {
        id: SEO_DEEP_RUN,
        feature: super::FEATURE,
        help: "specialists audit a site on the person's plan",
        label: "Run a deep audit",
        class: Class::External,
        scope: Scope::Site,
        input: Schema {
            props: &[SITE, PROJECT, ENGINE, MODEL],
        },
        output: "deep",
        example: r#"{"site": 3}"#,
        errors: super::WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_run,
        render: render_started,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SEO_DEEP_STOP,
        feature: super::FEATURE,
        help: "stop a deep audit; done parts stay",
        label: "Stop a deep audit",
        class: Class::Write,
        scope: Scope::Site,
        input: Schema { props: &[SITE] },
        output: "deep",
        example: r#"{"site": 3}"#,
        errors: super::WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_stop,
        render: render_stopped,
        self_service: false,
        person: None,
    },
    ActionSpec {
        id: SEO_DEEP_SUBMIT,
        feature: super::FEATURE,
        help: "specialist hands in a part",
        label: "Hand in audit part",
        class: Class::Write,
        scope: Scope::Session,
        input: Schema {
            props: &[
                HAND_DEEP,
                HAND_PART,
                CHECKED,
                REASON,
                SUMMARY,
                PAGES_CHECKED,
                FINDINGS,
            ],
        },
        output: "part, score",
        example: r#"{"deep": 1, "part": "schema", "checked": true, "pages_checked": 6, "summary": "Service pages have no structured data.", "findings": [{"title": "Service pages have no structured data", "detail": "Google cannot show prices for them.", "proof": "/services has no JSON-LD.", "urls": ["/services"], "severity": "high"}]}"#,
        errors: super::WRITE_ERRORS,
        undo: Undo::None,
        bind: bind_submit,
        render: render_taken,
        self_service: true,
        person: None,
    },
];

pub static EVENTS: [EventSpec; 2] = [
    EventSpec {
        topic: SEO_DEEP_CHANGED,
        feature: super::FEATURE,
        help: "deep audit progress: counts",
        hub_kind: SEO_DEEP_CHANGED,
        render: render_event,
    },
    EventSpec {
        topic: SEO_DEEP_FINISHED,
        feature: super::FEATURE,
        help: "a deep audit ended: counts",
        hub_kind: SEO_DEEP_FINISHED,
        render: render_event,
    },
];

fn deep_of(input: &Value, name: &str) -> Option<DeepId> {
    int_param(input, name).map(DeepId)
}

fn parsed<T: std::str::FromStr>(input: &Value, name: &str) -> Option<T> {
    str_of(input, name).and_then(|text| text.parse().ok())
}

fn bind_page(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let address = str_of(params, "address").ok_or_else(|| {
        bad(
            SEO_PAGE,
            "`address`: a path on the site",
            Some(r#"forge_read("seo.page", {"site": 3, "address": "/"})"#),
        )
    })?;
    Ok(seo(SeoCall::DeepPage {
        site: site_of(params, SEO_PAGE)?,
        address: address.to_owned(),
        view: str_of(params, "view")
            .and_then(|view| serde_json::from_value(Value::String(view.to_owned())).ok())
            .unwrap_or_default(),
        cursor: cursor_of(params).unwrap_or(0),
    }))
}

fn render_page(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let page = match reply_of(SEO_PAGE, reply)? {
        SeoReply::DeepPage(page) => page,
        SeoReply::Refused(refusal) => return Err(refused(SEO_PAGE, refusal, params)),
        _ => return Err(unexpected_reply(SEO_PAGE)),
    };
    let kind = page
        .content_type
        .as_deref()
        .map(|kind| clean(kind, 40))
        .unwrap_or_else(|| "no content type".to_owned());
    let mut text = format!(
        "{} {} · {kind} · {} ms · {} bytes · {} view · {} reads left\n",
        page.status,
        clean(&page.url, 160),
        page.ms,
        page.bytes,
        page.view.as_str(),
        page.reads_left,
    );
    text.push_str(&fence_untrusted(CRAWLED_SOURCE, &page.part));
    let more = page.next.map(|next| more_hint(SEO_PAGE, params, next));
    if let Some(hint) = &more {
        text.push_str(&format!("more: {hint}"));
    }
    Ok(read_outcome(
        text.trim_end().to_owned(),
        json!(page),
        params,
        ctx,
        more,
    ))
}

fn bind_deep(params: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(seo(SeoCall::Deep {
        site: site_of(params, SEO_DEEP)?,
        project: (ctx.project.0 > 0).then_some(ctx.project),
        deep: deep_of(params, "deep"),
        part: parsed::<DeepPart>(params, "part"),
        severity: parsed::<DeepSeverity>(params, "severity"),
        cursor: cursor_of(params),
        limit: Some(DEEP_PAGE_SIZE),
    }))
}

fn bind_compare(params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(seo(SeoCall::DeepCompare {
        site: site_of(params, SEO_DEEP_COMPARE)?,
        deep: deep_of(params, "deep"),
        with: deep_of(params, "with"),
    }))
}

fn bind_run(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let engine = match str_of(input, "engine") {
        None => None,
        Some(text) => Some(
            serde_json::from_value::<EngineKind>(Value::String(text.to_owned())).map_err(|_| {
                bad(
                    SEO_DEEP_RUN,
                    format!("`engine`: no engine \"{}\"", clean(text, 32)),
                    Some(r#"forge_do("seo.deep.run", {"site": 3, "engine": "claude"})"#),
                )
            })?,
        ),
    };
    let project = int_param(input, "project")
        .map(ProjectId)
        .or((ctx.project.0 > 0).then_some(ctx.project));
    Ok(seo(SeoCall::DeepRun {
        site: site_of(input, SEO_DEEP_RUN)?,
        project,
        engine,
        model: str_of(input, "model").map(str::to_owned),
    }))
}

fn bind_stop(input: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(seo(SeoCall::DeepStop {
        site: site_of(input, SEO_DEEP_STOP)?,
    }))
}

fn bind_submit(input: &Value, ctx: &BindCtx) -> Result<Request, SurfaceError> {
    let example = r#"forge_find("seo.deep.submit") shows an example"#;
    let part = parsed::<DeepPart>(input, "part")
        .ok_or_else(|| bad(SEO_DEEP_SUBMIT, "`part`: name your part", Some(example)))?;
    let findings = match input.get("findings") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => {
            serde_json::from_value::<Vec<DeepFindingInput>>(value.clone()).map_err(|err| {
                bad(
                    SEO_DEEP_SUBMIT,
                    format!("`findings`: {}", clean(&err.to_string(), 160)),
                    Some(example),
                )
            })?
        }
    };
    Ok(seo(SeoCall::DeepSubmit {
        session: target_id(ctx)?,
        hand: Box::new(DeepHandIn {
            deep: deep_of(input, "deep").unwrap_or(DeepId(0)),
            part,
            checked: input
                .get("checked")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            reason: str_of(input, "reason").map(str::to_owned),
            summary: str_of(input, "summary").unwrap_or_default().to_owned(),
            pages_checked: int_param(input, "pages_checked")
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
            findings,
        }),
    }))
}

fn score_word(score: Option<u8>) -> String {
    score.map_or_else(|| "no score".to_owned(), |score| format!("{score}/100"))
}

fn run_line(row: &DeepRow, now_ms: i64) -> String {
    format!(
        "deep {} · {} · {} · {} ago · {} parts checked",
        row.id.0,
        row.state,
        score_word(row.score),
        age(now_ms, row.started_ms),
        row.checked_parts,
    )
}

fn finding_line(finding: &DeepFindingRow) -> String {
    format!(
        "#{} {} {} · {} · {} · {} · proof: {}",
        finding.id.0,
        finding.severity,
        finding.part,
        clean(&finding.title, 80),
        plural(
            u32::try_from(finding.urls.len()).unwrap_or(u32::MAX),
            "address"
        ),
        finding
            .urls
            .first()
            .map(|url| clean(url, 60))
            .unwrap_or_default(),
        clean(&finding.proof, 80),
    )
}

fn plan_line(view: &DeepView) -> String {
    let plan = &view.plan;
    let engine = serde_json::to_value(plan.engine)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    format!(
        "a run uses up to 8 specialists on {engine} {} · last used {}",
        plan.model.as_deref().unwrap_or("default model"),
        plan.last_tokens.map_or_else(
            || "no figure yet".to_owned(),
            |tokens| format!("{tokens} tokens")
        ),
    )
}

fn part_lines(report: &DeepReport) -> Vec<String> {
    report
        .parts
        .iter()
        .map(|row| match row.state {
            PartState::Checked => format!(
                "{} {} · {} findings",
                row.part,
                score_word(row.score),
                row.findings
            ),
            state => format!(
                "{} {} {}",
                row.part,
                state.as_str().replace('_', " "),
                row.reason
                    .as_deref()
                    .map(|reason| clean(reason, 80))
                    .unwrap_or_default()
            ),
        })
        .collect()
}

fn render_deep(reply: Reply, params: &Value, ctx: &RenderCtx) -> Result<ReadOutcome, SurfaceError> {
    let view = match reply_of(SEO_DEEP, reply)? {
        SeoReply::Deep(view) => view,
        SeoReply::Refused(refusal) => return Err(refused(SEO_DEEP, refusal, params)),
        _ => return Err(unexpected_reply(SEO_DEEP)),
    };
    let data = json!(view);
    let mut header = vec![plan_line(&view)];
    let Some(report) = &view.report else {
        header.push(format!(
            "no deep audit yet · forge_do(\"{SEO_DEEP_RUN}\", {{\"site\": {}}}) asks the user",
            view.site.0
        ));
        return Ok(read_outcome(header.join("\n"), data, params, ctx, None));
    };
    header.push(run_line(&report.row, ctx.now_ms));
    header.extend(
        view.runs
            .iter()
            .filter(|row| row.id != report.row.id)
            .take(3)
            .map(|row| format!("earlier: {}", run_line(row, ctx.now_ms))),
    );
    header.push(format!("{} {}", report.headline, report.advice));
    header.extend(part_lines(report));
    header.push(format!("{} findings, fix first:", report.total_findings));
    let lines: Vec<String> = report.findings.iter().map(finding_line).collect();
    let cursor = cursor_of(params).unwrap_or(0);
    let (_, shown) = fit_crawled(header.clone(), &lines, Vec::new());
    let next = cursor + u32::try_from(shown).unwrap_or(u32::MAX);
    let more =
        (next < report.total_findings && shown > 0).then(|| more_hint(SEO_DEEP, params, next));
    let footer = more
        .iter()
        .map(|hint| format!("more: {hint}"))
        .collect::<Vec<_>>();
    let (text, _) = fit_crawled(header, &lines, footer);
    Ok(read_outcome(text, data, params, ctx, more))
}

fn diff_lines(label: &str, rows: &[DeepFindingRow], out: &mut Vec<String>) {
    out.extend(
        rows.iter()
            .map(|row| format!("{label}: {}", finding_line(row))),
    );
}

fn compare_header(diff: &DeepDiff) -> Vec<String> {
    let mut header = vec![format!(
        "deep {} {} against deep {} {}",
        diff.now.id.0,
        score_word(diff.now.score),
        diff.before.id.0,
        score_word(diff.before.score),
    )];
    header.extend(diff.parts.iter().map(|row| {
        format!(
            "{} {} was {}",
            row.part,
            score_word(row.now),
            score_word(row.before)
        )
    }));
    header.push(format!(
        "{} new · {} fixed · {} still there · {} not checked this time",
        diff.fresh.len(),
        diff.fixed.len(),
        diff.still.len(),
        diff.unknown.len()
    ));
    header
}

fn render_compare(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let diff = match reply_of(SEO_DEEP_COMPARE, reply)? {
        SeoReply::DeepCompare(diff) => diff,
        SeoReply::Refused(refusal) => return Err(refused(SEO_DEEP_COMPARE, refusal, params)),
        _ => return Err(unexpected_reply(SEO_DEEP_COMPARE)),
    };
    let mut lines = Vec::new();
    diff_lines("new", &diff.fresh, &mut lines);
    diff_lines("fixed", &diff.fixed, &mut lines);
    diff_lines("still", &diff.still, &mut lines);
    let header = compare_header(&diff);
    let (text, _) = if lines.is_empty() {
        fit(header, &lines, Vec::new())
    } else {
        fit_crawled(header, &lines, Vec::new())
    };
    Ok(read_outcome(text, json!(diff), params, ctx, None))
}

fn render_started(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(SEO_DEEP_RUN, reply)? {
        SeoReply::DeepStarted { site, deep } => Ok(ActOutcome {
            text: format!(
                "deep audit {} started on site {} · forge_wait([\"{SEO_DEEP_FINISHED}\"])",
                deep.0, site.0
            ),
            data: json!({"site": site.0, "deep": deep.0}),
            undo: None,
        }),
        SeoReply::Refused(refusal) => Err(refused(SEO_DEEP_RUN, refusal, input)),
        _ => Err(unexpected_reply(SEO_DEEP_RUN)),
    }
}

fn render_stopped(
    reply: Reply,
    input: &Value,
    _ctx: &RenderCtx,
) -> Result<ActOutcome, SurfaceError> {
    match reply_of(SEO_DEEP_STOP, reply)? {
        SeoReply::DeepStopped { site, deep } => Ok(ActOutcome {
            text: format!("deep audit {} on site {} is stopping", deep.0, site.0),
            data: json!({"site": site.0, "deep": deep.0}),
            undo: None,
        }),
        SeoReply::Refused(refusal) => Err(refused(SEO_DEEP_STOP, refusal, input)),
        _ => Err(unexpected_reply(SEO_DEEP_STOP)),
    }
}

fn render_taken(reply: Reply, input: &Value, _ctx: &RenderCtx) -> Result<ActOutcome, SurfaceError> {
    match reply_of(SEO_DEEP_SUBMIT, reply)? {
        SeoReply::DeepTaken { deep, part, score } => Ok(ActOutcome {
            text: match score {
                Some(score) => format!("{part} handed in for deep audit {} · {score}/100", deep.0),
                None => format!("{part} handed in as not checked for deep audit {}", deep.0),
            },
            data: json!({"deep": deep.0, "part": part.as_str(), "score": score}),
            undo: None,
        }),
        SeoReply::Refused(refusal) => {
            let mut err = refused(SEO_DEEP_SUBMIT, refusal, input);
            if err.code == SurfaceErrorCode::BadInput && err.next.is_none() {
                err.next = Some("fix that field and hand in again".to_owned());
            }
            Err(err)
        }
        _ => Err(unexpected_reply(SEO_DEEP_SUBMIT)),
    }
}

fn render_event(event: &Event) -> Option<String> {
    let found = DeepEvent::from_payload(&event.payload)?;
    Some(format!(
        "deep audit {} of site {} {} · {} checked · {} not checked · {} findings",
        found.deep.0, found.site.0, found.state, found.checked, found.not_checked, found.findings,
    ))
}
