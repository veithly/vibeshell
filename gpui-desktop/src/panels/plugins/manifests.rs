use super::{Panels, PluginManifest, Prompt, button, grants, row, stack, tag};
use crate::{i18n::tr, theme::Palette};
use directories::UserDirs;
use gpui::{Context, Div, PathPromptOptions, prelude::*};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
};
use vibeshell_native_core::plugins::{
    MAX_MANIFEST_BYTES, ManifestValidationPolicy, parse_manifest,
};

fn read_manifest(path: &Path) -> Result<PluginManifest, String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES as u64 {
        return Err("Choose a regular JSON file up to 256 KiB.".into());
    }
    let mut json = String::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_string(&mut json)
        .map_err(|e| e.to_string())?;
    parse_manifest(&json, ManifestValidationPolicy::External)
}

fn write_manifest(path: &Path, manifest: &PluginManifest) -> Result<(), String> {
    // Never export per-device preferences, grants or user input, nor overwrite
    // an existing file on platforms where the picker offers no confirmation.
    let mut json = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
    json.push('\n');
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("Choose a new filename: {e}"))?;
    file.write_all(json.as_bytes()).map_err(|e| e.to_string())
}

impl Panels {
    pub(super) fn import_manifest(&mut self, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose plugin JSON".into()),
        });
        let generation = self.plugins.generation;
        self.plugins.busy = Some("Reading manifest…");
        self.plugins.notice = None;
        cx.spawn(async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) => {
                    cx.background_spawn(async move {
                        paths.first().map(|path| read_manifest(path)).transpose()
                    })
                    .await
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err("File picker unavailable.".into()),
            };
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.plugins;
                if generation != s.generation {
                    return;
                }
                s.busy = None;
                match result {
                    Ok(Some(m))
                        if s.records.iter().any(|record| {
                            record.source == super::PluginSource::Builtin
                                && record.manifest.id == m.id
                        }) =>
                    {
                        s.notice = Some(Err(crate::i18n::localized!(
                            cx,
                            "Cannot import “{}”. This ID belongs to a built-in plugin.",
                            "无法导入“{}”：该 ID 已被内置插件使用。",
                            m.id
                        )));
                    }
                    Ok(Some(m)) => s.prompt = Some(Prompt::Import(m)),
                    Ok(None) => (),
                    Err(e) => s.notice = Some(Err(e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn import_review(
        &self,
        manifest: &PluginManifest,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let replace = self
            .plugins
            .records
            .iter()
            .any(|r| r.manifest.id == manifest.id);
        stack()
            .child(format!("{}  ·  {}", manifest.name, manifest.id))
            .child(format!("{}  ·  {}", manifest.author, tag(cx, manifest)))
            .child(manifest.description.clone())
            .child(grants(cx, manifest))
            .child(tr(cx, if replace {
                "Replace this plugin? Its permissions will be revoked. Preferences are preserved."
            } else {
                "Imported plugins start disabled with no grants. Nothing will run."
            }))
            .child(
                row()
                    .child(button(cx, p, "Cancel", |this, _, _| {
                        this.plugins.cancel_review()
                    }))
                    .child(
                        button(
                            cx,
                            p,
                            if replace {
                                "Replace disabled"
                            } else {
                                "Import disabled"
                            },
                            |this, _, cx| {
                                let s = &mut this.plugins;
                                let Some(Prompt::Import(m)) = s.prompt.take() else {
                                    return;
                                };
                                match serde_json::to_string(&m)
                                    .map_err(|e| e.to_string())
                                    .and_then(|json| s.host()?.import_plugin(&json))
                                {
                                    Ok(r) => {
                                        if let Some(previous) = s
                                            .records
                                            .iter()
                                            .find(|old| old.manifest.id == r.manifest.id)
                                            .and_then(|old| old.lifetime)
                                        {
                                            cx.set_global(super::RevokedInstance(
                                                previous.instance,
                                            ));
                                        }
                                        s.refresh(Some(&r.manifest.id));
                                    }
                                    Err(e) => s.notice = Some(Err(e)),
                                }
                            },
                        )
                        .text_color(p.accent),
                    ),
            )
    }

    pub(super) fn export_manifest(&mut self, cx: &mut Context<Self>) {
        let Some(dirs) = UserDirs::new() else {
            self.plugins.notice = Some(Err("No home folder available.".into()));
            return;
        };
        let Some(manifest) = self.plugins.record().map(|r| r.manifest.clone()) else {
            return;
        };
        let picker = cx.prompt_for_new_path(
            dirs.download_dir().unwrap_or_else(|| dirs.home_dir()),
            Some(&format!("{}.plugin.json", manifest.id)),
        );
        self.plugins.busy = Some("Exporting manifest…");
        self.plugins.notice = None;
        let generation = self.plugins.generation;
        cx.spawn(async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(path))) => Some(
                    cx.background_spawn(async move {
                        write_manifest(&path, &manifest).map(|_| "Manifest exported.".into())
                    })
                    .await,
                ),
                Ok(Ok(None)) => None,
                _ => Some(Err("Save dialog unavailable.".into())),
            };
            let _ = this.update(cx, |this, cx| {
                let s = &mut this.plugins;
                if generation == s.generation {
                    s.busy = None;
                    s.notice = result;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
