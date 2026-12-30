use crate::plugins::{
    builtin_catalog, parse_manifest, ManifestValidationPolicy, PluginLifetime, PluginManifest,
    PluginPermission, PluginRecord, PluginSource, MAX_PLUGIN_OUTPUT_BYTES,
};
use crate::storage::{Database, PluginInstallation};
use chrono::Utc;
use serde_json::Value;
use std::collections::HashMap;

/// Whether an installed plugin may exercise `required` right now.
///
/// Built-in manifests ship with the app: when an update grants a new
/// permission (e.g. `local_exec` for local sessions), installations made by an
/// older build still hold the stale grant snapshot — deriving from the current
/// catalog manifest self-heals those instead of forcing a reinstall. External
/// manifests are user-reviewed at enable time and can only change through a
/// re-import (which revokes grants), so their stored snapshot stays
/// authoritative.
pub(crate) fn permission_satisfied(
    source: PluginSource,
    manifest: &PluginManifest,
    granted: &[PluginPermission],
    required: &PluginPermission,
) -> bool {
    match source {
        PluginSource::Builtin => manifest.permissions.contains(required),
        PluginSource::External => granted.contains(required),
    }
}

/// Capture at most one plugin-sized buffer per stream, but keep draining both
/// streams so a verbose child cannot deadlock on a full pipe. All work is timed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) async fn run_local_command(
    command: &str,
    stdin: Option<&str>,
) -> Result<String, String> {
    use std::process::Stdio;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
    async fn capture(mut reader: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
        let mut output = Vec::new();
        let mut chunk = [0; 8192];
        loop {
            let count = reader.read(&mut chunk).await?;
            if count == 0 {
                return Ok(output);
            }
            let keep = count.min((MAX_PLUGIN_OUTPUT_BYTES + 1).saturating_sub(output.len()));
            output.extend_from_slice(&chunk[..keep]);
        }
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut child = tokio::process::Command::new(shell)
        .arg("-c")
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("Failed to spawn plugin: {error}"))?;
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("Missing stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| std::io::Error::other("Missing stderr"))?;
        let write = async {
            if let Some(mut handle) = child.stdin.take() {
                if let Some(password) = stdin {
                    handle.write_all(format!("{password}\n").as_bytes()).await?;
                }
            }
            Ok::<_, std::io::Error>(())
        };
        let (mut output, stderr, ()) = tokio::try_join!(capture(stdout), capture(stderr), write)?;
        let status = child.wait().await?;
        output.extend_from_slice(&stderr);
        Ok::<_, std::io::Error>((status, String::from_utf8_lossy(&output).into_owned()))
    })
    .await
    .map_err(|_| "Local plugin timed out after 60s".to_string())?
    .map_err(|error| format!("Local plugin failed: {error}"))?;
    if !result.0.success() {
        return Err(format!(
            "Local plugin exited with {}: {}",
            result.0,
            result.1.chars().take(4096).collect::<String>()
        ));
    }
    Ok(result.1)
}

pub(crate) fn list_plugins(db: &Database) -> Result<Vec<PluginRecord>, String> {
    let installations = db.plugin_catalog().map_err(|error| error.to_string())?;
    let installed_by_id: HashMap<_, _> = installations
        .iter()
        .map(|(installation, lifetime)| {
            (installation.plugin_id.as_str(), (installation, *lifetime))
        })
        .collect();

    let mut records = Vec::new();
    for manifest in builtin_catalog()? {
        if let Some(&(installation, lifetime)) = installed_by_id.get(manifest.id.as_str()) {
            let mut record = record_from_installation(installation, lifetime)?;
            record.manifest = manifest;
            records.push(record);
        } else {
            records.push(PluginRecord {
                settings: manifest.default_settings.clone(),
                manifest,
                source: PluginSource::Builtin,
                installed: false,
                enabled: false,
                granted_permissions: Vec::new(),
                installed_at: None,
                lifetime: None,
            });
        }
    }

    for (installation, lifetime) in installations {
        if installation.source == PluginSource::External.as_str() {
            records.push(record_from_installation(&installation, lifetime)?);
        }
    }

    Ok(records)
}

pub fn install_builtin(db: &Database, plugin_id: &str) -> Result<PluginRecord, String> {
    let manifest = builtin_catalog()?
        .into_iter()
        .find(|manifest| manifest.id == plugin_id)
        .ok_or_else(|| format!("Built-in plugin not found: {}", plugin_id))?;
    let existing = db
        .plugin_installation_get(plugin_id)
        .map_err(|error| error.to_string())?;
    if existing
        .as_ref()
        .is_some_and(|installation| installation.source != PluginSource::Builtin.as_str())
    {
        return Err(format!(
            "Plugin id is already used by an external plugin: {}",
            plugin_id
        ));
    }

    let now = Utc::now().timestamp();
    let installation = PluginInstallation {
        plugin_id: manifest.id.clone(),
        version: manifest.version.clone(),
        manifest_json: serde_json::to_string(&manifest)
            .map_err(|error| format!("Failed to encode plugin manifest: {}", error))?,
        source: PluginSource::Builtin.as_str().to_string(),
        enabled: true,
        granted_permissions_json: serde_json::to_string(&manifest.permissions)
            .map_err(|error| format!("Failed to encode plugin permissions: {}", error))?,
        settings_json: existing
            .as_ref()
            .map(|installation| installation.settings_json.clone())
            .unwrap_or_else(|| manifest.default_settings.to_string()),
        installed_at: existing
            .as_ref()
            .map(|installation| installation.installed_at)
            .unwrap_or(now),
        updated_at: now,
    };
    let lifetime = db
        .replace_plugin(&installation)
        .map_err(|error| error.to_string())?;
    record_from_installation(&installation, lifetime)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn install_external_manifest(
    db: &Database,
    manifest_json: &str,
) -> Result<PluginRecord, String> {
    let manifest = parse_manifest(manifest_json, ManifestValidationPolicy::External)?;
    if builtin_catalog()?
        .iter()
        .any(|builtin| builtin.id == manifest.id)
    {
        return Err(format!(
            "External plugin id conflicts with a built-in plugin: {}",
            manifest.id
        ));
    }

    let existing = db
        .plugin_installation_get(&manifest.id)
        .map_err(|error| error.to_string())?;
    let now = Utc::now().timestamp();
    let installation = PluginInstallation {
        plugin_id: manifest.id.clone(),
        version: manifest.version.clone(),
        manifest_json: serde_json::to_string(&manifest)
            .map_err(|error| format!("Failed to encode plugin manifest: {}", error))?,
        source: PluginSource::External.as_str().to_string(),
        enabled: false,
        granted_permissions_json: "[]".to_string(),
        settings_json: existing
            .as_ref()
            .filter(|installation| installation.source == PluginSource::External.as_str())
            .map(|installation| installation.settings_json.clone())
            .unwrap_or_else(|| manifest.default_settings.to_string()),
        installed_at: existing
            .as_ref()
            .map(|installation| installation.installed_at)
            .unwrap_or(now),
        updated_at: now,
    };
    let lifetime = db
        .replace_plugin(&installation)
        .map_err(|error| error.to_string())?;
    record_from_installation(&installation, lifetime)
}

pub fn set_plugin_enabled(
    db: &Database,
    plugin_id: &str,
    enabled: bool,
) -> Result<PluginRecord, String> {
    set_plugin_enabled_for(db, plugin_id, enabled, None)
}

pub(crate) fn set_plugin_enabled_for(
    db: &Database,
    plugin_id: &str,
    enabled: bool,
    selected: Option<PluginLifetime>,
) -> Result<PluginRecord, String> {
    let (mut installation, lifetime) = db
        .plugin_state(plugin_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("Plugin is not installed: {}", plugin_id))?;
    let source = PluginSource::parse(&installation.source)?;
    let manifest = manifest_for_installation(&installation, &source)?;

    installation.enabled = enabled;
    installation.granted_permissions_json = if enabled {
        serde_json::to_string(&manifest.permissions)
            .map_err(|error| format!("Failed to encode plugin permissions: {}", error))?
    } else {
        "[]".to_string()
    };
    installation.updated_at = Utc::now().timestamp();
    let lifetime = db
        .update_plugin_grants(&installation, selected.unwrap_or(lifetime))
        .map_err(|error| error.to_string())?;
    record_from_installation(&installation, lifetime)
}

pub(crate) fn manifest_for_installation(
    installation: &PluginInstallation,
    source: &PluginSource,
) -> Result<PluginManifest, String> {
    if source == &PluginSource::Builtin {
        return builtin_catalog()?
            .into_iter()
            .find(|manifest| manifest.id == installation.plugin_id)
            .ok_or_else(|| format!("Built-in plugin not found: {}", installation.plugin_id));
    }

    parse_manifest(
        &installation.manifest_json,
        ManifestValidationPolicy::External,
    )
}

pub(crate) fn record_from_installation(
    installation: &PluginInstallation,
    lifetime: PluginLifetime,
) -> Result<PluginRecord, String> {
    let source = PluginSource::parse(&installation.source)?;
    let manifest = manifest_for_installation(installation, &source)?;
    let granted_permissions =
        serde_json::from_str(&installation.granted_permissions_json).unwrap_or_default();
    let settings = serde_json::from_str(&installation.settings_json)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| manifest.default_settings.clone());

    Ok(PluginRecord {
        manifest,
        source,
        installed: true,
        enabled: installation.enabled,
        granted_permissions,
        settings,
        installed_at: Some(installation.installed_at),
        lifetime: Some(lifetime),
    })
}

pub(crate) fn truncate_output(mut output: String) -> (String, bool) {
    if output.len() <= MAX_PLUGIN_OUTPUT_BYTES {
        return (output, false);
    }

    let mut boundary = MAX_PLUGIN_OUTPUT_BYTES;
    while !output.is_char_boundary(boundary) {
        boundary -= 1;
    }
    output.truncate(boundary);
    (output, true)
}
