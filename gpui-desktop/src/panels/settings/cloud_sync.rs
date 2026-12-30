//! A picker grants access only while the initiating settings page owns it.
//! Never show a credential, pairing bundle or raw provider response as text.
use super::{Panels, Section, field};
use crate::{i18n::tr, panels::Page};
use directories::UserDirs;
use gpui::{ClipboardItem, Context, Entity, PathPromptOptions, Window, prelude::*};
use gpui_base::input::{InputEvent, InputState};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use vibeshell_native_core::{
    Backend,
    cloud_sync::{
        CloudSyncFileOperation, CloudSyncFileReport, CloudSyncPairingInfo, CloudSyncReport,
        CloudSyncStatus, SyncProviderConfig, SyncProviderKind, VaultAuthorization, VaultCommand,
        VaultReceipt,
    },
};

mod view;

#[cfg(all(test, feature = "ui-tests", debug_assertions))]
mod tests;

struct Form {
    endpoint: Entity<InputState>,
    gist_id: Entity<InputState>,
    token: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    pairing_code: Entity<InputState>,
}

impl Form {
    fn new(window: &mut Window, cx: &mut Context<Panels>) -> Self {
        let form = Self {
            endpoint: field("WebDAV URL (HTTPS)", "", false, window, cx),
            gist_id: field("Gist ID (optional)", "", false, window, cx),
            token: field("GitHub token", "", true, window, cx),
            username: field("Username", "", false, window, cx),
            password: field("Password", "", true, window, cx),
            pairing_code: field("Pairing code", "", true, window, cx),
        };
        for field in [&form.endpoint, &form.token, &form.pairing_code] {
            cx.subscribe(field, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        form
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    CreateGist,
    CreateWebDav,
    Join,
    Sync,
    Lock,
    Pick,
    File(CloudSyncFileOperation),
}

impl Operation {
    fn label(self) -> &'static str {
        match self {
            Self::CreateGist | Self::CreateWebDav => "Creating vault…",
            Self::Join => "Joining vault…",
            Self::Sync => "Syncing…",
            Self::Lock => "Locking…",
            Self::Pick => "Waiting for a file…",
            Self::File(CloudSyncFileOperation::Import) => "Importing workspace…",
            Self::File(CloudSyncFileOperation::Export) => "Exporting workspace…",
        }
    }

    // Never forward raw HTTP response bodies, provider input or JSON payloads.
    fn failure(self, error: Option<&str>) -> &'static str {
        match self {
            Self::Join => "Could not join. Check the pairing code and try again.",
            Self::CreateWebDav => {
                "Could not create the vault. Check the HTTPS file URL and sign-in details."
            }
            Self::CreateGist => "Could not create the vault. Check the Gist ID, token and network.",
            Self::Sync => "Sync failed. Check the network and provider access, then retry.",
            Self::Lock => "Could not lock the vault. Try again.",
            Self::Pick => "Could not open the file dialog. Try again.",
            Self::File(CloudSyncFileOperation::Export) => {
                "Export failed. Check write access and the 16 MiB size limit."
            }
            Self::File(CloudSyncFileOperation::Import) => match error {
                Some("Portable sync import exceeds the 16 MiB size limit") => {
                    "Import failed. The file exceeds 16 MiB."
                }
                Some("Unsupported VibeShell portable sync file version") => {
                    "Import failed. Choose a VibeShell v1 workspace file."
                }
                Some("Portable sync files cannot contain deletion records") => {
                    "Import failed. The file contains deletion records."
                }
                _ => {
                    "Import failed. Check file access and choose a valid VibeShell workspace file."
                }
            },
        }
    }
}

struct Pending {
    operation: Operation,
    // Either the page revokes this request or the worker starts I/O, once.
    claimed: Arc<AtomicBool>,
    withdrawn: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.claimed.store(true, Ordering::Release);
    }
}

enum Receipt {
    Vault(VaultAuthorization, VaultReceipt),
    File(CloudSyncFileReport),
}

#[derive(Default)]
pub(super) struct State {
    backend: Option<Backend>,
    authorization: Option<VaultAuthorization>,
    vault_generation: u64,
    webdav: bool,
    form: Option<Form>,
    pairing: Option<CloudSyncPairingInfo>,
    copied: bool,
    report: Option<CloudSyncReport>,
    file_report: Option<CloudSyncFileReport>,
    busy: Option<Pending>,
    error: Option<&'static str>,
}

impl State {
    fn forget_secrets(&mut self) {
        // Drop the inputs themselves, including selection, IME and undo history.
        self.form = None;
        self.pairing = None;
        self.copied = false;
    }

    pub(super) fn clear(&mut self) {
        self.forget_secrets();
        self.authorization = None;
        self.report = None;
        self.file_report = None;
        self.error = None;
        if let Some(job) = &mut self.busy {
            // Never cancel an explicit lock, even when Close follows immediately.
            if job.operation == Operation::Lock || job.claimed.swap(true, Ordering::AcqRel) {
                // Serialize started mutations until they return. Do not restore
                // their results (especially pairing codes) into another page.
                job.withdrawn = true;
            } else {
                self.busy = None;
            }
        }
    }

    fn bind_authorization(&mut self, authorization: VaultAuthorization) {
        if self.authorization == Some(authorization) {
            return;
        }
        if self.authorization.is_some() {
            self.forget_secrets();
            self.report = None;
            self.error = None;
        }
        self.authorization = Some(authorization);
        self.vault_generation = self.vault_generation.wrapping_add(1);
    }

    fn status(&mut self) -> Option<CloudSyncStatus> {
        let (authorization, status) = self.backend.as_ref()?.cloud_sync_authorized_status();
        self.bind_authorization(authorization);
        Some(status)
    }

    fn start(&mut self, operation: Operation) -> Arc<AtomicBool> {
        let claimed = Arc::new(AtomicBool::new(false));
        self.busy = Some(Pending {
            operation,
            claimed: claimed.clone(),
            withdrawn: false,
        });
        self.error = None;
        self.file_report = None;
        if operation == Operation::Sync {
            self.report = None;
        }
        claimed
    }

    fn owns(&self, ticket: &Arc<AtomicBool>) -> bool {
        self.busy
            .as_ref()
            .is_some_and(|job| Arc::ptr_eq(&job.claimed, ticket))
    }
}

impl Panels {
    pub(crate) fn set_cloud_sync_backend(&mut self, backend: Option<&Backend>) {
        self.settings.cloud.clear();
        self.settings.cloud.backend = backend.cloned();
    }

    fn cloud_active(&self) -> bool {
        self.page == Page::Settings && self.settings.section == Section::CloudSync
    }

    fn cloud_run(
        &mut self,
        operation: Operation,
        work: impl FnOnce(Backend) -> Result<Receipt, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.cloud_active() || self.settings.cloud.busy.is_some() {
            return;
        }
        let state = &mut self.settings.cloud;
        let Some(backend) = state.backend.clone() else {
            return;
        };
        let ticket = state.start(operation);
        let claim = ticket.clone();
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    if operation != Operation::Lock && claim.swap(true, Ordering::AcqRel) {
                        return None;
                    }
                    Some(work(backend).map_err(|error| operation.failure(Some(&error))))
                })
                .await;
            let Some(result) = result else { return };
            let _ = weak.update(cx, |this, cx| {
                let active = this.cloud_active();
                let state = &mut this.settings.cloud;
                if !state.owns(&ticket) {
                    return;
                }
                // Retire our own job even when its original view is gone.
                let job = state.busy.take().unwrap();
                cx.notify();
                if !active || job.withdrawn {
                    return;
                }
                match result {
                    Ok(Receipt::Vault(authorization, receipt)) => {
                        let Some(backend) = state.backend.clone() else {
                            return;
                        };
                        // A sibling may have changed the authorization after the
                        // operation returned but before this frame was dispatched.
                        if !backend.with_cloud_authorization(authorization, || {
                            state.bind_authorization(authorization);
                            match receipt {
                                VaultReceipt::Paired(info) => state.pairing = Some(info),
                                VaultReceipt::Locked => state.clear(),
                                VaultReceipt::Synced(report) => state.report = Some(report),
                            }
                        }) {
                            state.clear();
                        }
                    }
                    Ok(Receipt::File(report)) => state.file_report = Some(report),
                    Err(message) => state.error = Some(message),
                }
            });
        })
        .detach();
    }

    fn cloud_vault(&mut self, command: VaultCommand, cx: &mut Context<Self>) {
        // Capture what was rendered, never resolve a new target in the worker.
        let Some(reviewed) = self.settings.cloud.authorization else {
            return;
        };
        let operation = match &command {
            VaultCommand::Create(SyncProviderConfig::GithubGist { .. }) => Operation::CreateGist,
            VaultCommand::Create(SyncProviderConfig::WebDav { .. }) => Operation::CreateWebDav,
            VaultCommand::Join(_) => Operation::Join,
            VaultCommand::Sync => Operation::Sync,
            VaultCommand::Lock => Operation::Lock,
        };
        self.cloud_run(
            operation,
            move |backend| {
                backend
                    .cloud_sync_run(reviewed, command)
                    .map(|(auth, result)| Receipt::Vault(auth, result))
            },
            cx,
        );
    }

    fn cloud_connect(&mut self, join: bool, cx: &mut Context<Self>) {
        if !self.cloud_active() || self.settings.cloud.busy.is_some() {
            return;
        }
        let state = &mut self.settings.cloud;
        let Some(form) = state.form.take() else {
            return;
        };
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let command = if join {
            VaultCommand::Join(value(&form.pairing_code))
        } else if state.webdav {
            VaultCommand::Create(SyncProviderConfig::WebDav {
                endpoint: value(&form.endpoint),
                username: value(&form.username),
                password: value(&form.password),
            })
        } else {
            let id = value(&form.gist_id).trim().to_owned();
            VaultCommand::Create(SyncProviderConfig::GithubGist {
                gist_id: (!id.is_empty()).then_some(id),
                token: value(&form.token),
            })
        };
        self.cloud_vault(command, cx);
    }

    fn cloud_copy(&mut self, cx: &mut Context<Self>) {
        if !self.cloud_active() || self.settings.cloud.busy.is_some() {
            return;
        }
        let state = &mut self.settings.cloud;
        let (Some(backend), Some(authorization), Some(info)) =
            (&state.backend, state.authorization, &state.pairing)
        else {
            return;
        };
        if backend.with_cloud_authorization(authorization, || {
            cx.write_to_clipboard(ClipboardItem::new_string(info.pairing_code.clone()));
        }) {
            state.copied = true;
        } else {
            state.clear();
        }
    }

    fn cloud_lock(&mut self, cx: &mut Context<Self>) {
        if !self.cloud_active() || self.settings.cloud.busy.is_some() {
            return;
        }
        self.settings.cloud.forget_secrets();
        self.cloud_vault(VaultCommand::Lock, cx);
    }

    fn cloud_file(
        &mut self,
        operation: CloudSyncFileOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use CloudSyncFileOperation::{Export, Import};
        if !self.cloud_active() || self.settings.cloud.busy.is_some() {
            return;
        }
        let state = &mut self.settings.cloud;
        state.file_report = None;
        let picker = match operation {
            Export => {
                let Some(dirs) = UserDirs::new() else {
                    state.error = Some("Could not locate the home folder.");
                    return;
                };
                let save = cx.prompt_for_new_path(
                    dirs.home_dir(),
                    Some("vibeshell-workspace.vibeshell-sync.json"),
                );
                cx.spawn(async move |_, _| match save.await {
                    Ok(Ok(path)) => Ok(path),
                    _ => Err(()),
                })
            }
            Import => {
                let open = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(tr(cx, "Import workspace file").into()),
                });
                cx.spawn(async move |_, _| match open.await {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => Ok(paths.pop()),
                    Ok(Ok(None)) => Ok(None),
                    _ => Err(()),
                })
            }
        };
        let ticket = state.start(Operation::Pick);
        cx.spawn_in(window, async move |weak, cx| {
            let path = picker.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.settings.cloud.owns(&ticket) {
                    return;
                }
                this.settings.cloud.busy = None;
                cx.notify();
                if !this.cloud_active() || !window.is_visible() {
                    return;
                }
                let path = match path {
                    Ok(Some(path)) => path,
                    Ok(None) => return,
                    Err(()) => {
                        this.settings.cloud.error = Some(Operation::Pick.failure(None));
                        return;
                    }
                };
                this.cloud_run(
                    Operation::File(operation),
                    move |backend| {
                        match operation {
                            Export => backend.cloud_sync_export_file(&path),
                            Import => backend.cloud_sync_import_file(&path),
                        }
                        .map(Receipt::File)
                    },
                    cx,
                );
            });
        })
        .detach();
    }
}
