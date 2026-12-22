/// Every `admin` (people only) catalogue action, with the reason it is not for agents.
/// A new `admin` action fails `admin_actions_are_the_documented_people_only_list` until it is
/// listed here with a reason; configuration a person can ask an agent for belongs behind
/// `approval::ASK_ALWAYS` instead.
pub const PEOPLE_ONLY_BY_DESIGN: &[(&str, &str)] = &[
    (
        "approval.rule.add",
        "an agent never writes the rules that let it skip asking",
    ),
    (
        "approval.rule.remove",
        "an agent never changes the rules that decide when it asks",
    ),
    ("grant.set", "an agent never widens its own permissions"),
    (
        "grant.leads.set",
        "an agent never widens its own permissions",
    ),
    (
        "remote.mode.set",
        "it opens or closes a remote control channel to this PC",
    ),
    (
        "remote.abilities.set",
        "it decides what a paired phone may do on this PC",
    ),
    (
        "remote.pair",
        "it pairs a new device that can control this PC",
    ),
    (
        "remote.device.revoke",
        "it changes who holds remote control of this PC",
    ),
    (
        "plugin.grant",
        "approving a plugin's held permissions is a trust decision",
    ),
    ("plugin.signer.set", "trusting a publisher is a trust root"),
    (
        "app.data.move",
        "it closes Forge, stops every agent's daemon and moves all of Forge's data",
    ),
    (
        "session.answer",
        "an answer is the person's own words; an agent never answers for them",
    ),
    (
        "session.question.skip",
        "dismissing a question is the person's call; an agent never skips for them",
    ),
    (
        "workflow.enable",
        "turning a workflow on lets it run unattended",
    ),
    (
        "workflow.gate.decide",
        "a gate is a person's decision by definition",
    ),
    (
        "planner.card.done",
        "done is a person's claim, not a head's (D147g)",
    ),
    ("seo.site.add", "people only"),
    ("seo.site.link", "people only"),
    ("seo.site.remove", "people only"),
    (
        "evidence.rea.install",
        "REA is on hold until the app is finished",
    ),
];
