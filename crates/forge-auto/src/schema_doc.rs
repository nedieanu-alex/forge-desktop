pub const SCHEMA_TEXT: &str = r#"A workflow is <project>/.forge-workflows/<slug>.yaml, slug [a-z0-9-]{1,48}, at most 64 KiB.
name: <text, 1-80>
triggers:            omit for manual only
  - manual
  - webhook          local POST with the token shown when a person turns it on
  - schedule: {every: 30m}                       5m to 7d
  - schedule: {at: "09:30", days: [mon, fri]}    local time; days default every day
  - git: {branch: main}                          tip moved; or {tag: "v*"} for a new tag
  - seo: {site: 3, on: audit_finished, min_errors: 1}
inputs:
  version: {required: true}                      or {default: "1.0"}; values match [A-Za-z0-9._-]{1,64}
touches:             everything the steps may reach; your own project is implied
  projects: [5]
  sites: [3]
  servers:
    web-1: {ssh: deploy@host, url: https://example.com}
  vault: [deploy-token]
steps:               1 to 30, run in order; each has id [a-z0-9_-], optional name, what, timeout (10m, max 2h), env
  - id: build
    run: [cargo, build, --release]               or shell: "...", cwd: sub/dir, class: write|external|destructive
    env: {MODE: release, TOKEN: {vault: deploy-token}}
  - id: audit
    do: seo.audit.run                            any catalogue action that is not admin, people-only or session-scoped
    input: {site: 3}
  - id: review
    agent: "Review the diff. End with VERDICT: pass or VERDICT: fail <reason>"
    mode: plan                                   plan|ask|build; engine, model, effort optional
  - id: approve
    gate: "You approve the release notes"       only a person passes it; timeout 24h, max 7d
  - id: merge
    git: {merge: {from: dev, into: main}}        or {tag: "v{{ inputs.version }}"} or {push: {remote: origin, refs: [main]}}
    or {branch: {name: forge/fix, from: main}} then {back: true}; both need everything committed
  - id: deploy
    deploy: {ssh: {server: web-1, command: ./deploy.sh}}   or {run: [...]} / {shell: "..."}
    health: {server: web-1, path: /health, status: 200, timeout: 60s}
  - id: smoke
    browser: {server: web-1, pages: [/, /blog], contains: {/: Welcome}, console_errors: 0}
  - id: seo
    seo: {site: 3, max_errors: 0}
Forge itself tells the person when a run fails or waits at a gate; no step is needed for that.
rollback:            runs when a step at or after `after` fails or the run is stopped there
  after: deploy
  steps: [{id: undo, deploy: {ssh: {server: web-1, command: ./rollback.sh}}}]
Rules: class = the highest step class (script write, do = its entry, agent write, gate and browser read, branch, back, merge and tag write, push and deploy external, seo write). Deploy and push need a gate earlier in the run; other external or destructive steps need a gate before them or a rollback covering them. Only {{ inputs.<name> }} and {{ run.n }} expand. Secrets never go in YAML: use env {vault: <name>} with the name in touches.vault. A saved workflow stays off until a person turns on that exact content.
"#;

pub const TEMPLATES: &[(&str, &str)] = &[("release", include_str!("../templates/release.yaml"))];
