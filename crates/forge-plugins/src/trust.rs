use forge_core::ipc_plugins::{SignerRow, Trust};
use forge_plugin_api::sign::{content_digest, verify_table};
use forge_plugin_api::{SignatureDecl, parse_manifest};

use crate::PluginError;

pub const TRUST_NEXT: &str = "Trust this publisher in Settings › Plugins first";

fn short(key: &str) -> String {
    let mut text: String = key.chars().take(24).collect();
    if key.chars().count() > 24 {
        text.push('…');
    }
    text
}

pub fn verify(
    raw: &[u8],
    signature: Option<&SignatureDecl>,
    trusted: &[SignerRow],
) -> Result<Trust, PluginError> {
    let Some(signature) = signature else {
        return Ok(Trust::Unsigned);
    };
    let (_, table) = parse_manifest(raw)?;
    verify_table(&table, signature).map_err(|e| PluginError::Signature(e.to_string()))?;
    match trusted.iter().find(|row| row.key == signature.signer) {
        Some(row) => Ok(Trust::Signed {
            name: row.name.clone(),
            key: row.key.clone(),
        }),
        None => Err(PluginError::Signature(format!(
            "signed by a publisher you do not trust yet ({}). {TRUST_NEXT}",
            short(&signature.signer)
        ))),
    }
}

pub fn check_content(
    declared: Option<&str>,
    files: impl IntoIterator<Item = (String, String)>,
) -> Result<(), PluginError> {
    let Some(declared) = declared else {
        return Err(PluginError::Signature(
            "a signed manifest must declare content_sha256; ask the author to sign it again with forge-plugin-sign"
                .to_owned(),
        ));
    };
    if content_digest(files) == declared {
        Ok(())
    } else {
        Err(PluginError::Signature(
            "the plugin's files do not match its signed manifest, so a file changed after signing; get a fresh copy from its author"
                .to_owned(),
        ))
    }
}

pub fn check_pin(installed: &Trust, incoming: &Trust) -> Result<(), PluginError> {
    match (installed, incoming) {
        (Trust::Unsigned, _) => Ok(()),
        (Trust::Signed { key: old, .. }, Trust::Signed { key: new, .. }) if old == new => Ok(()),
        (Trust::Signed { name: old, .. }, Trust::Signed { name: new, .. }) => {
            Err(PluginError::Signature(format!(
                "this plugin is signed by {old} but the update is signed by {new}; updates must come from the same publisher. Remove the plugin and install it again if you trust {new}"
            )))
        }
        (Trust::Signed { name, .. }, Trust::Unsigned) => Err(PluginError::Signature(format!(
            "this plugin is signed by {name} but the update is not signed; ask the publisher for a signed update"
        ))),
    }
}
