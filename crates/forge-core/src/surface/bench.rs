use serde_json::{Value, json};

use super::catalogue::{ReadFormat, cut, unexpected_reply};
use super::error::{SurfaceError, SurfaceErrorCode};
use super::exposure::Exposure;
use super::schema::Schema;
use super::spec::{ActionSpec, BindCtx, EventSpec, ReadOutcome, RenderCtx, ResourceSpec, Scope};
use crate::index::{BenchRow, IndexCall, IndexError, IndexReply};
use crate::ipc::{Reply, Request};

pub const FEATURE: &str = "bench";
pub const BENCH_REPORTS: &str = "bench.reports";

pub const EXPOSE_REPORTS: Exposure = Exposure::Resource(BENCH_REPORTS);

pub const LATER: &[&str] = &[];

pub const TEXT_CAP_BYTES: usize = 3_200;
const MORE_LINE_BYTES: usize = 64;
const HEADLINE_CHARS: usize = 220;

pub static RESOURCES: [ResourceSpec; 1] = [ResourceSpec {
    id: BENCH_REPORTS,
    feature: FEATURE,
    help: "code index benchmark reports, newest first; reading never runs a benchmark",
    label: "List benchmark reports",
    scope: Scope::App,
    params: Schema::EMPTY,
    fields: &["rows"],
    bind: bind_reports,
    render: render_reports,
}];

pub static ACTIONS: [ActionSpec; 0] = [];
pub static EVENTS: [EventSpec; 0] = [];

fn bind_reports(_params: &Value, _ctx: &BindCtx) -> Result<Request, SurfaceError> {
    Ok(Request::Index {
        cap: None,
        call: IndexCall::BenchReports,
    })
}

fn row_text(row: &BenchRow) -> String {
    let mut line = String::new();
    if row.synthetic {
        line.push_str("SYNTHETIC ");
    }
    line.push_str(&format!("{} {} · {}", row.date, row.name, row.engine));
    if let Some(model) = &row.model {
        line.push(' ');
        line.push_str(model);
    }
    line.push_str(&format!(
        " · {} runs · {} held-out · {} · {}",
        row.runs,
        row.tasks,
        cut(&row.headline, HEADLINE_CHARS),
        cut(&row.path, 160)
    ));
    line
}

fn render_reports(
    reply: Reply,
    params: &Value,
    ctx: &RenderCtx,
) -> Result<ReadOutcome, SurfaceError> {
    let Reply::Index { reply } = reply else {
        return Err(unexpected_reply(BENCH_REPORTS));
    };
    let mut rows = match reply.result.map_err(failed)? {
        IndexReply::Bench { rows } => rows,
        IndexReply::View { .. }
        | IndexReply::Plan { .. }
        | IndexReply::Installed { .. }
        | IndexReply::Explored { .. }
        | IndexReply::Viewed { .. }
        | IndexReply::Symbols { .. }
        | IndexReply::Ok => return Err(unexpected_reply(BENCH_REPORTS)),
    };
    rows.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.name.cmp(&b.name)));
    let mut text = String::from(BENCH_REPORTS);
    let mut shown = 0;
    for row in &rows {
        let line = row_text(row);
        if text.len() + 1 + line.len() > TEXT_CAP_BYTES - MORE_LINE_BYTES {
            break;
        }
        text.push('\n');
        text.push_str(&line);
        shown += 1;
    }
    if rows.is_empty() {
        text.push_str("\nno benchmark report yet");
    } else if shown < rows.len() {
        text.push_str(&format!(
            "\n… {} older reports not shown",
            rows.len() - shown
        ));
    }
    let data = json!({"rows": rows});
    if ReadFormat::of(params) == ReadFormat::Json {
        text = data.to_string();
    }
    Ok(ReadOutcome {
        text,
        data,
        rev: ctx.rev,
        more: None,
    })
}

fn failed(err: IndexError) -> SurfaceError {
    SurfaceError {
        code: SurfaceErrorCode::Unavailable,
        message: cut(&err.to_string(), 200),
        valid: Vec::new(),
        example: None,
        next: None,
    }
}
