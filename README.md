<p align="center">
  <img src="assets/banner.svg" width="100%" alt="Forge: your coding agents, working as a team">
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-1.100-FF6A2B?style=for-the-badge&logo=rust&logoColor=white&labelColor=1A1917">
  <img alt="Interface: egui" src="https://img.shields.io/badge/UI-egui-FF8A3D?style=for-the-badge&labelColor=1A1917">
  <img alt="Windows" src="https://img.shields.io/badge/Windows-x64-5FD38A?style=for-the-badge&labelColor=1A1917">
  <img alt="macOS" src="https://img.shields.io/badge/macOS-Apple%20Silicon-5FD38A?style=for-the-badge&logo=apple&logoColor=white&labelColor=1A1917">
  <img alt="Linux" src="https://img.shields.io/badge/Linux-x64-5FD38A?style=for-the-badge&logo=linux&logoColor=white&labelColor=1A1917">
  <br>
  <img alt="No telemetry" src="https://img.shields.io/badge/telemetry-none-F5B942?style=for-the-badge&labelColor=1A1917">
  <img alt="No account" src="https://img.shields.io/badge/account-not%20needed-F5B942?style=for-the-badge&labelColor=1A1917">
  <img alt="Version 0.3.0, early" src="https://img.shields.io/badge/version-0.3.0%20early-B49CFF?style=for-the-badge&labelColor=1A1917">
</p>

<h3 align="center">Forge is a desktop app that runs your AI coding agents as a team.</h3>

<p align="center">
  It uses the agents you already have, such as Claude Code or Codex, with the plans you already pay for.<br>
  You get the chat, the editor, the browser and the review in one fast native window.
</p>

<p align="center">
  <picture>
    <source type="image/avif" srcset="assets/tour.avif">
    <img src="assets/tour.webp" width="100%" alt="A tour of Forge: a lead and its heads, one head up close, source control with the git graph, the planner, an SEO audit and automations">
  </picture>
</p>
<p align="center"><sub>Real screens from the app, filled with sample data.</sub></p>

<img src="assets/rule.svg" width="100%" alt="">

## One request, a whole team

<p align="center">
  <img src="assets/team.svg" width="100%" alt="You ask once. The lead plans, the heads work in parallel, the lead reviews and merges into your project">
</p>

Pick **Hydra** in the message box and one agent becomes the lead. It plans the work, hands the parts to other agents (the *heads*), reviews what they bring back and merges it. You can mix engines, watch every head live, and step in whenever you like.

## What's inside

<table>
  <tr>
    <td width="50%" valign="top"><h3>⚒️ You set the limits</h3>Agents ask before they act, on a card with the exact command. Trust them more? Give one chat, one project or all of Forge full control.</td>
    <td width="50%" valign="top"><h3>🧠 It knows your code</h3>The built-in 3D index hands agents the right code, so they search less. <a href="#the-3d-index">More below</a>.</td>
  </tr>
  <tr>
    <td valign="top"><h3>📝 A real workspace</h3>Editor, terminal, search, source control and a git graph, next to the conversation.</td>
    <td valign="top"><h3>🎨 Live canvas</h3>Pages and designs appear as they are built. Edit the text in place or pin a comment on what should change.</td>
  </tr>
  <tr>
    <td valign="top"><h3>🌐 Agent browser</h3>Agents open and test real pages while you watch. Take over at any moment.</td>
    <td valign="top"><h3>📋 Planner</h3>A board where every task can carry its own brief, and an agent can pick it up from there.</td>
  </tr>
  <tr>
    <td valign="top"><h3>📈 SEO workspace</h3>Audit a site, see what matters most and hand the fixes to an agent.</td>
    <td valign="top"><h3>🔁 Automations</h3>Repeat the boring parts, with steps that wait for your approval.</td>
  </tr>
  <tr>
    <td valign="top"><h3>💡 A brain</h3>Agents remember what cost them effort and the rules you give them. Read, change or delete every line.</td>
    <td valign="top"><h3>🤝 Your own agents</h3>Make an agent once, with its own instructions and skills, and use it in any team and any project.</td>
  </tr>
  <tr>
    <td valign="top"><h3>🧰 Skill packs</h3>60 ready-made skills for engineering, blogging, ads and SEO. Bring your own too.</td>
    <td valign="top"><h3>⏪ Undo for agents</h3>Checkpoints let you rewind a session to how things were before.</td>
  </tr>
</table>

## An assistant you can talk to

Click the anvil in the top corner three times, and one assistant for the whole app appears. Type to him, or just talk.

- **He works in every project.** Tell him what you want, and he starts the right agents and follows their work.
- **He speaks and listens on your computer.** The voices and the speech recognition run locally. You download them once, from inside the app.
- **He can work while you sleep.** Tell him to work alone. He sets aside what needs you, pauses at 80% of your agent's usage limit, and has a report ready when you are back.
- **He has his own permissions.** At first he asks before he sends something out, deletes for good or installs anything. Your saved passwords and remote access stay closed to him.

## The 3D index

> [!WARNING]
> **Work in progress.** The index is on by default and usable today, but it is still being tuned. It can miss things, and it may change between versions.

Before an agent can change your code, it has to find the right parts of it. The 3D index is Forge's own engine for that. Forge builds it on your computer, and it looks at every piece of code in three ways:

| | |
|---|---|
| **Structure** | what calls it, what it uses and where it lives |
| **Meaning** | what its names and words are about |
| **Time** | what changed recently, and what this session already looked at |

Then it answers like a map. You get the full source where the question points, only signatures a little further out, and just names beyond that. The agent can zoom in on anything, and Forge remembers what it has already shown.

## Works with

<p align="center">
  <img alt="Claude Code" src="https://img.shields.io/badge/Claude%20Code-242220?style=for-the-badge&logo=claude&logoColor=FF8A3D">
  <img alt="Codex" src="https://img.shields.io/badge/Codex-242220?style=for-the-badge">
  <img alt="Cursor Agent" src="https://img.shields.io/badge/Cursor%20Agent-242220?style=for-the-badge&logo=cursor&logoColor=white">
  <img alt="OpenCode" src="https://img.shields.io/badge/OpenCode-242220?style=for-the-badge">
  <img alt="Any ACP agent" src="https://img.shields.io/badge/any%20ACP%20agent-242220?style=for-the-badge">
</p>

Forge finds the agents installed on your computer and uses them with your own sign-in.

<img src="assets/rule.svg" width="100%" alt="">

## Yours, on your computer

- **No Forge account, no Forge server, no telemetry.** Your projects and sessions stay on your machine. The agents you use still talk to their own providers, as they always do.
- **What goes online:** Forge refreshes its public lists of models and agents once a day, and one switch in Settings turns that off. Extra tools are downloaded only when you ask.

## Build it

You need [Rust](https://rustup.rs) and the usual C++ tools: Visual Studio Build Tools on Windows, Xcode Command Line Tools on a Mac. The right Rust version is picked up by itself. Building on a Linux computer has not been tried yet; the Linux downloads are built from this same code.

```sh
git clone https://github.com/nedieanu-alex/forge-desktop.git
cd forge-desktop
cargo run --release -p forge-app
```

<details>
<summary><b>Find your way around the code</b></summary>
<br>

| Crate | What it does |
|---|---|
| `forge-app` | The program itself: window, start-up, command line |
| `forge-ui` | Every screen, drawn with egui |
| `forge-daemon` | The background service that keeps sessions running |
| `forge-core` | Shared types, and the one catalogue of actions that people and agents use |
| `forge-engines` | Finds and talks to the agents |
| `forge-hydra`, `forge-git` | The team: separate worktrees, reviews and merges |
| `forge-index3d` | The code index |
| `forge-canvas`, `forge-browser` | The canvas and the agent browser |
| `forge-auto`, `forge-seo`, `forge-packs` | Automations, SEO and skill packs |
| `forge-vault`, `forge-paths`, `forge-store` | Secrets, files on disk and the database |

</details>

## Why it's public

I built Forge for myself, because I wanted my coding agents to work as a team in one place. Then I figured it could help other people too, and that other people could help make it better. So here it is.

If something breaks or you have an idea, open an issue. Pull requests from a fork are welcome. By sending one, you confirm that the work is yours and let me use it in Forge under any licence, including a commercial one.

## Status

Forge is young, and version 0.3.0 says so. Windows is where it is built and tested most. **Linux is new and experimental**, and the Mac version is tried less than the Windows one. If something doesn't work there, please open an issue. Expect rough edges.

## Licence

Free for non-commercial use. You may read, build, change and share Forge under the [PolyForm Noncommercial License](LICENSE). Selling it, or using this code in anything commercial, needs my permission first.

The parts made by others keep their own licences, credited in [NOTICE](NOTICE).

<p align="center"><img src="assets/rule.svg" width="100%" alt=""><br><sub>Made with fire and Rust.</sub></p>
