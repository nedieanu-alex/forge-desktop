use forge_core::ipc_plugins::{
    GrantState, PluginCall, PluginId, PluginReply, PluginRow, PluginState,
};
use forge_core::surface::Class;
use forge_core::surface::plugins::PLUGIN_CHANGED;

use crate::agent::port::PortConnection;
use crate::agent::{AgentPort, PortCommandId, PortEvent, PortOutcome};

#[derive(Clone, Debug, PartialEq)]
pub struct PluginCommand {
    pub plugin: PluginId,
    pub plugin_name: String,
    pub command: String,
    pub title: String,
    pub class: Class,
    pub off: Option<String>,
}

#[derive(Debug, Default)]
pub struct PluginCommands {
    commands: Vec<PluginCommand>,
    started: bool,
    stale: bool,
    pending: Option<PortCommandId>,
}

pub fn commands_of(rows: &[PluginRow]) -> Vec<PluginCommand> {
    let mut out = Vec::new();
    for row in rows.iter().filter(|row| row.enabled) {
        let off = match &row.state {
            PluginState::Ready | PluginState::Starting | PluginState::Running => None,
            PluginState::Crashed { .. } => {
                Some("the plugin crashed; restart it in Settings › Plugins".to_owned())
            }
            PluginState::Hung => {
                Some("the plugin is not answering; restart it in Settings › Plugins".to_owned())
            }
            PluginState::Off | PluginState::Blocked { .. } | PluginState::Unavailable { .. } => {
                continue;
            }
        };
        for command in row
            .commands
            .iter()
            .filter(|command| command.grant == GrantState::Granted)
        {
            out.push(PluginCommand {
                plugin: row.id.clone(),
                plugin_name: row.display_name.clone(),
                command: command.id.clone(),
                title: command.title.clone(),
                class: command.class,
                off: off.clone(),
            });
        }
    }
    out
}

impl PluginCommands {
    pub fn commands(&self) -> &[PluginCommand] {
        &self.commands
    }

    pub fn sync(&mut self, port: &mut dyn AgentPort) {
        if !self.started {
            self.started = true;
            self.stale = true;
        }
        if self.stale && self.pending.is_none() {
            self.stale = false;
            self.pending = Some(port.plugins(PluginCall::List));
        }
    }

    pub fn on_event(&mut self, event: &PortEvent) {
        match event {
            PortEvent::Command { id, result, .. } if self.pending == Some(*id) => {
                self.pending = None;
                self.commands = match result {
                    Ok(PortOutcome::Plugins {
                        reply: PluginReply::Plugins { rows, .. },
                        ..
                    }) => commands_of(rows),
                    _ => Vec::new(),
                };
            }
            PortEvent::Daemon(event) if event.kind == PLUGIN_CHANGED => self.stale = true,
            PortEvent::Connection(PortConnection::Connected { .. }) => self.stale = true,
            _ => {}
        }
    }
}
