//! The daemon methods of the file library (`files/*`): folders, files and
//! versions on this device, imports and exports by absolute path, opened
//! copies, the trash, verification, sharing a version to a channel and
//! saving a shared file; and the cloud: backups a person asks for
//! (`files/backup*`), the account's backup inventory, fetching, deleting
//! and verifying a cloud copy (`files/cloud_*`), freeing a verified
//! version's local chunks (`files/evict`), and share links for people
//! outside dMsg (`files/share_link*`, `files/share_revoke`), and links that
//! receive files from them (`files/request*`). Nothing here uploads by itself.

use crate::daemon::Daemon;
use crate::params::{absolute, number, optional, parse, text, to_json};
use dmsg_client::{
    Client,
    channel::{self, Draft},
    hold::Hold,
    library::{
        SearchFilter, VerifyReport, backup,
        catalog::ROOT,
        cloud, import, link, open, reading,
        request::{self, RequestDraft, RequestTerms},
        storage,
    },
};
use dmsg_types::{Error, Result};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

/// The methods this module serves.
pub(crate) const METHODS: [&str; 58] = [
    "files/list",
    "files/tree",
    "files/show",
    "files/search",
    "files/search_listing",
    "files/tags",
    "files/mkdir",
    "files/rename",
    "files/move",
    "files/update",
    "files/import",
    "files/import_cancel",
    "files/export",
    "files/preview",
    "files/open",
    "files/open_list",
    "files/open_cleanup",
    "files/versions",
    "files/version_use",
    "files/version_delete",
    "files/trash",
    "files/restore",
    "files/purge",
    "files/verify",
    "files/usage",
    "files/local_only",
    // Deprecated cloud-space RPCs; retained for explicit callers, not desktop UI.
    "files/storage",
    "files/storage_refresh",
    "files/storage_action",
    "files/share_quote",
    "files/share_channel",
    "files/save_shared",
    "files/backup",
    "files/backup_status",
    "files/backup_retry",
    "files/download_status",
    "files/download_retry",
    "files/download_cancel",
    "files/backup_cancel",
    "files/backup_run",
    "files/cloud_list",
    "files/cloud_status",
    "files/cloud_refresh",
    "files/cloud_fetch",
    "files/cloud_delete",
    "files/cloud_verify",
    "files/cloud_usage",
    "files/cloud_breakdown",
    "files/evict",
    "files/share_link",
    "files/share_links",
    "files/share_revoke",
    "files/request_create",
    "files/requests",
    "files/request_revoke",
    "files/request_files",
    "files/request_save",
    "files/request_delete_file",
];

/// The events a method's success announces.
pub(crate) fn events_of(method: &str) -> &'static [&'static str] {
    match method {
        "files/list"
        | "files/tree"
        | "files/show"
        | "files/search"
        | "files/search_listing"
        | "files/tags"
        | "files/import_cancel"
        | "files/export"
        | "files/preview"
        | "files/open_list"
        | "files/verify"
        | "files/usage"
        | "files/local_only"
        | "files/backup_status"
        | "files/download_status"
        | "files/cloud_list"
        | "files/cloud_status"
        | "files/cloud_usage"
        | "files/cloud_breakdown"
        | "files/share_links"
        | "files/requests"
        | "files/request_files"
        | "files/storage"
        | "files/share_quote" => &[],
        "files/share_channel" => &["channel/changed", "files/changed"],
        _ => &["files/changed"],
    }
}

/// `ids`, else the single `id`.
fn ids(params: &Value) -> Result<Vec<String>> {
    if let Some(list) = params["ids"].as_array() {
        return list
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| Error::InvalidInput("ids".into()))
            })
            .collect();
    }
    Ok(vec![text(params, "id")?])
}

fn is_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The folder a request names: an ID, `root` or nothing for the root, or
/// a `/`-separated path from the root, created on the way when `create`.
fn folder(client: &mut Client, value: &Value, create: bool) -> Result<String> {
    match value.as_str() {
        None | Some("") | Some(ROOT) => Ok(ROOT.into()),
        Some(id) if is_id(id) => Ok(id.into()),
        Some(path) if create => Ok(client.files_mkdir_path(path)?.id),
        Some(path) => client.files_folder_by_path(path),
    }
}

impl Daemon {
    /// Run one of [`METHODS`].
    pub(crate) async fn call_files(&self, method: &str, params: &Value) -> Result<Value> {
        // The whole library is scanned beside the client, not under it.
        if method == "files/verify" && params["id"].is_null() {
            let (check, versions) = self.check_library().await?;
            return Ok(to_json(&VerifyReport {
                versions,
                blobs_checked: check.blobs_checked,
                blobs_bad: check.blobs_bad,
            }));
        }
        // Cancellation does not wait for the import's next client step.
        if method == "files/import_cancel" {
            self.import_cancel.store(true, Ordering::SeqCst);
            return Ok(json!({"cancelled": true}));
        }
        if method == "files/import" {
            return self.import_files(params).await;
        }
        let h = self.hold();
        match method {
            "files/open" => {
                return Ok(to_json(
                    &open::open(&h, &text(params, "id")?, params["version"].as_str()).await?,
                ));
            }
            "files/usage" => return Ok(to_json(&reading::usage(&h).await?)),
            "files/local_only" => return Ok(to_json(&h.with(|c| c.local_only()).await?)),
            "files/export" => {
                return Ok(to_json(
                    &reading::export(
                        &h,
                        &text(params, "id")?,
                        params["version"].as_str(),
                        &absolute(params, "path")?,
                    )
                    .await?,
                ));
            }
            "files/preview" => {
                return Ok(to_json(
                    &reading::preview(&h, &text(params, "id")?, params["version"].as_str()).await?,
                ));
            }
            "files/verify" => {
                return Ok(to_json(
                    &reading::verify(&h, &text(params, "id")?, params["version"].as_str()).await?,
                ));
            }
            _ => {}
        }
        if let Some(answer) = self.call_files_cloud(method, params).await {
            return answer;
        }
        let mut client = self.client().lock().await;
        let id = || text(params, "id");
        let version = params["version"].as_str();
        match method {
            "files/list" => {
                let trash = params["trash"].as_bool().unwrap_or(false);
                let folder = folder(&mut client, &params["folder"], false)?;
                Ok(to_json(&client.files_list(&folder, trash)?))
            }
            "files/tree" => Ok(to_json(&client.files_tree()?)),
            "files/show" => Ok(to_json(&client.files_show(&id()?)?)),
            "files/search" => {
                let filter = SearchFilter {
                    folder: match params["folder"].is_null() {
                        true => None,
                        false => Some(folder(&mut client, &params["folder"], false)?),
                    },
                    starred: params["starred"].as_bool().unwrap_or(false),
                    tag: params["tag"].as_str().map(str::to_string),
                };
                let query = params["query"].as_str().unwrap_or_default();
                Ok(to_json(&client.files_search(query, &filter)?))
            }
            "files/search_listing" => {
                let trash = params["trash"].as_bool().unwrap_or(false);
                let filter = SearchFilter {
                    folder: match trash || params["folder"].is_null() {
                        true => None,
                        false => Some(folder(&mut client, &params["folder"], false)?),
                    },
                    starred: params["starred"].as_bool().unwrap_or(false),
                    tag: params["tag"].as_str().map(str::to_string),
                };
                let query = params["query"].as_str().unwrap_or_default();
                Ok(to_json(
                    &client.files_search_listing(query, &filter, trash)?,
                ))
            }
            "files/tags" => Ok(to_json(&client.files_tags()?)),
            "files/mkdir" => match params["path"].as_str() {
                Some(path) => Ok(to_json(&client.files_mkdir_path(path)?)),
                None => {
                    let parent = folder(&mut client, &params["parent"], false)?;
                    Ok(to_json(
                        &client.files_mkdir(&parent, &text(params, "name")?)?,
                    ))
                }
            },
            "files/rename" => {
                let id = id()?;
                client.files_rename(&id, &text(params, "name")?)?;
                Ok(json!({"id": id}))
            }
            "files/move" => {
                let target = folder(&mut client, &params["folder"], false)?;
                let ids = ids(params)?;
                client.files_move(&ids, &target)?;
                Ok(json!({"moved": ids.len(), "folder": target}))
            }
            "files/update" => {
                let tags: Option<Vec<String>> = optional(params, "tags", parse)?;
                let note = params["note"].as_str().map(str::to_string);
                let starred = params["starred"].as_bool();
                Ok(to_json(&client.files_update(
                    &id()?,
                    tags,
                    note,
                    starred,
                )?))
            }
            "files/open_list" => Ok(to_json(&client.files_open_list()?)),
            "files/open_cleanup" => {
                let save = params["save"].as_bool().unwrap_or(false);
                // The copy saved as a version shows under its file's name.
                let name = match params["nonce"].as_str() {
                    Some(nonce) => client
                        .files_open_list()?
                        .into_iter()
                        .find(|copy| copy.nonce == nonce)
                        .map(|copy| copy.name),
                    None => None,
                };
                let mut progress = |done, total| {
                    self.emit(
                        "files/progress",
                        json!({"path": name, "done": done, "total": total}),
                    );
                };
                Ok(to_json(&client.files_open_cleanup(
                    params["nonce"].as_str(),
                    save,
                    &mut progress,
                )?))
            }
            "files/versions" => Ok(to_json(&client.files_versions(&id()?)?)),
            "files/version_use" => Ok(to_json(
                &client.files_version_use(&id()?, &text(params, "version")?)?,
            )),
            "files/version_delete" => Ok(to_json(
                &client.files_version_delete(&id()?, &text(params, "version")?)?,
            )),
            "files/trash" => {
                let ids = ids(params)?;
                client.files_trash(&ids)?;
                Ok(json!({"trashed": ids.len()}))
            }
            "files/restore" => {
                let ids = ids(params)?;
                client.files_restore(&ids)?;
                Ok(json!({"restored": ids.len()}))
            }
            "files/purge" => {
                let ids = match params["ids"].is_null() && params["id"].is_null() {
                    true => None,
                    false => Some(ids(params)?),
                };
                Ok(to_json(&client.files_purge(ids.as_deref())?))
            }
            #[allow(deprecated)] // Keep the deprecated RPC callable until its removal.
            "files/storage" => client.files_storage(),
            "files/share_links" => Ok(to_json(&client.files_share_links()?)),
            "files/requests" => Ok(to_json(&client.files_requests()?)),
            "files/backup_status" => Ok(to_json(&client.files_backup_status()?)),
            "files/download_status" => Ok(to_json(&client.files_download_status()?)),
            "files/backup_retry" => {
                client.files_backup_retry(params["id"].as_str(), params["version"].as_str())?;
                Ok(json!({"queued":true}))
            }
            "files/download_retry" => {
                client.files_download_retry(params["upload_id"].as_str())?;
                Ok(json!({"queued":true}))
            }
            "files/download_cancel" => {
                client.files_download_cancel(&text(params, "upload_id")?)?;
                Ok(json!({"cancelled":true}))
            }
            "files/cloud_list" => Ok(to_json(&client.files_cloud_list()?)),
            "files/cloud_status" => client.files_cloud_observation(),
            "files/evict" => Ok(to_json(&client.files_evict(&id()?, version)?)),
            _ => Err(Error::NotFound),
        }
    }

    /// Import in bounded steps; only imports take turns, so local reads and
    /// locking remain available while a large file is processed.
    async fn import_files(&self, params: &Value) -> Result<Value> {
        let h = self.hold();
        h.with(|c| Ok(c.session_state())).await?;
        let _turn = self.turn("import").await;
        let paths: Vec<PathBuf> = match params["paths"].as_array() {
            Some(list) => list
                .iter()
                .map(|p| {
                    let path = PathBuf::from(p.as_str().unwrap_or_default());
                    if path.is_absolute() {
                        Ok(path)
                    } else {
                        Err(Error::InvalidInput("paths must be absolute".into()))
                    }
                })
                .collect::<Result<_>>()?,
            None => vec![absolute(params, "path")?],
        };
        let target = h
            .with(|c| {
                let target = folder(c, &params["folder"], true)?;
                self.import_cancel.store(false, Ordering::SeqCst);
                c.files_import_cancel(Some(self.import_cancel.clone()));
                Ok(target)
            })
            .await?;
        let keep_both = params["keep_both"].as_bool().unwrap_or(false);
        let result = async {
            let mut imported = Vec::new();
            for path in &paths {
                let mut report = |file: &std::path::Path, done, total| {
                    self.emit(
                        "files/progress",
                        json!({"path": file.display().to_string(), "done": done, "total": total}),
                    );
                };
                if path.is_dir() {
                    imported.extend(
                        import::directory(&h, path, &target, keep_both, &mut report).await?,
                    );
                } else {
                    imported.push(
                        import::file(&h, path, &target, keep_both, &mut |done, total| {
                            report(path, done, total)
                        })
                        .await?,
                    );
                }
                self.emit("files/changed", json!({"method":"files/import"}));
            }
            Ok(to_json(&imported))
        }
        .await;
        let _ = h
            .with(|c| {
                c.files_import_cancel(None);
                Ok(())
            })
            .await;
        if result.is_err() {
            self.emit("files/changed", json!({"method":"files/import"}));
        }
        result
    }

    /// The methods of [`METHODS`] that reach the relay: uploads, downloads
    /// and the cloud's records, each waited on without the client; `None`
    /// for the others.
    async fn call_files_cloud(&self, method: &str, params: &Value) -> Option<Result<Value>> {
        let h = self.hold();
        let id = || text(params, "id");
        let version = params["version"].as_str();
        let progress = |job: &'static str, path: Value| {
            move |done: u64, total: u64| {
                self.emit(
                    "files/progress",
                    json!({"job": job, "path": path, "done": done, "total": total}),
                );
            }
        };
        let answer = async || -> Result<Option<Value>> {
            Ok(Some(match method {
                #[allow(deprecated)] // Deprecated RPC, retained for explicit callers.
                "files/storage_refresh" => {
                    let h = dmsg_client::hold::Unlocked::new(&h).await?;
                    storage::refresh(&h).await?
                }
                #[allow(deprecated)] // Deprecated RPC, retained for explicit callers.
                "files/storage_action" => {
                    storage::act(&h, &parse::<Vec<storage::Target>>(params, "targets")?).await?
                }
                "files/share_quote" => match params["upload_id"].as_str() {
                    Some(upload) => storage::quote_backup(&h, upload).await?,
                    None => storage::quote(&h, &id()?, version, params["channel"].as_str()).await?,
                },
                "files/share_channel" => {
                    let message_id = params["message_id"].as_str();
                    let _turn = self.message_turn(message_id).await;
                    let draft = Draft {
                        text: params["text"].as_str().unwrap_or_default().into(),
                        ..Default::default()
                    };
                    let channel = text(params, "channel")?;
                    channel::send_file(&h, &channel, &id()?, version, &draft, message_id).await?
                }
                "files/share_link" => {
                    let terms = link::LinkTerms {
                        expires_in_ms: params["expires_in_ms"].as_u64(),
                        max_downloads: params["max_downloads"].as_u64().unwrap_or(0),
                        password: params["password"].as_str().filter(|p| !p.is_empty()),
                        show_profile: params["show_profile"] == true,
                    };
                    let report = |path: Value| {
                        move |stage: &'static str, done: u64, total: u64| {
                            self.emit(
                                "files/progress",
                                json!({"job": "share", "path": path, "stage": stage, "done": done, "total": total}),
                            );
                        }
                    };
                    let link = match params["upload_id"].as_str() {
                        Some(upload) => {
                            link::share_backup_link(&h, upload, terms, &mut report(upload.into()))
                                .await?
                        }
                        None => {
                            let name = self.client().lock().await.files_show(&id()?)?.file.name;
                            link::share_link(&h, &id()?, version, terms, &mut report(name.into()))
                                .await?
                        }
                    };
                    to_json(&link)
                }
                "files/share_links" if params["refresh"] == true => {
                    to_json(&link::share_links_refresh(&h).await?)
                }
                "files/share_revoke" => {
                    to_json(&link::share_revoke(&h, &text(params, "share_id")?).await?)
                }
                "files/request_create" => {
                    let title = text(params, "title")?;
                    let draft = RequestDraft {
                        title: &title,
                        instructions: params["instructions"].as_str().unwrap_or_default(),
                        label: params["label"].as_str().unwrap_or_default(),
                    };
                    let terms = RequestTerms {
                        expires_in_ms: params["expires_in_ms"].as_u64(),
                        max_total_bytes: params["max_total_bytes"].as_u64(),
                    };
                    to_json(&request::request_create(&h, draft, terms).await?)
                }
                "files/requests" if params["refresh"] == true => {
                    to_json(&request::requests_refresh(&h).await?)
                }
                "files/request_revoke" => {
                    to_json(&request::request_revoke(&h, &text(params, "request_id")?).await?)
                }
                "files/request_files" => {
                    to_json(&request::request_files(&h, &text(params, "request_id")?).await?)
                }
                "files/request_save" => {
                    let upload = text(params, "upload_id")?;
                    let target = match params["folder"].is_null() {
                        true => None,
                        false => Some(folder(
                            &mut *self.client().lock().await,
                            &params["folder"],
                            true,
                        )?),
                    };
                    let root = params["root"].as_str().unwrap_or("Received");
                    let file = request::request_save(
                        &h,
                        &upload,
                        target.as_deref(),
                        root,
                        &mut |stage, done, total| {
                            self.emit(
                                "files/progress",
                                json!({"job": "request", "path": upload, "stage": stage, "done": done, "total": total}),
                            );
                        },
                    )
                    .await?;
                    to_json(&file)
                }
                "files/request_delete_file" => {
                    request::request_delete_file(&h, &text(params, "upload_id")?).await?;
                    json!({"deleted": true})
                }
                "files/backup" => {
                    let ids = ids(params)?;
                    let all = params["all_versions"].as_bool().unwrap_or(false);
                    h.with(|c| Ok(c.session_state())).await?;
                    let _turn = self.turn("backup-plan").await;
                    let queued = backup::backup(&h, &ids, all).await?;
                    self.wake();
                    to_json(&queued)
                }
                "files/backup_cancel" => {
                    backup::backup_cancel(&h, &id()?, &text(params, "version")?).await?;
                    json!({"cancelled": true})
                }
                "files/backup_run" => {
                    let turn = self.turn("backup").await;
                    to_json(&self.backup_pass(turn).await?)
                }
                "files/cloud_refresh" => {
                    let requested = dmsg_client::now_ms();
                    let session = h.with(|c| c.display_session()).await?;
                    let scoped = dmsg_client::display::Scoped { inner: &h, session };
                    let _turn = self.turn("files-cloud-inventory").await;
                    let observed = scoped.with(|c| c.files_cloud_observation()).await?;
                    if observed["observed_at_ms"]
                        .as_u64()
                        .is_some_and(|at| at >= requested)
                        || (params["force"] == false
                            && !scoped.with(|c| c.files_cloud_stale()).await?)
                    {
                        json!({"cached":true})
                    } else {
                        to_json(&cloud::cloud_refresh(&scoped).await?)
                    }
                }
                "files/cloud_fetch" | "files/cloud_verify" => {
                    let verify = method == "files/cloud_verify";
                    let upload = text(params, "upload_id")?;
                    let target = match verify || params["folder"].is_null() {
                        true => None,
                        false => Some(folder(
                            &mut *self.client().lock().await,
                            &params["folder"],
                            true,
                        )?),
                    };
                    if params["background"] == true {
                        return Ok(Some(to_json(
                            &h.with(|c| c.files_download_start(&upload, target.as_deref(), verify))
                                .await?,
                        )));
                    }
                    let _turn = self.turn("download").await;
                    let job = if verify { "verify" } else { "fetch" };
                    let mut counts = (0, 0);
                    let mut progress =
                        |done, total| {
                            counts = (done, total);
                            self.emit("files/progress", json!({
                            "job": job, "path": upload, "done": done, "total": total,
                            "stage": if done == total { "verifying" } else { "downloading" },
                        }));
                        };
                    let result = if verify {
                        cloud::cloud_verify(&h, &upload, &mut progress)
                            .await
                            .map(|check| to_json(&check))
                    } else {
                        cloud::cloud_fetch(&h, &upload, target.as_deref(), &mut progress)
                            .await
                            .map(|file| to_json(&file))
                    };
                    let error = match &result {
                        Ok(value) => value["error"].as_str().map(str::to_owned),
                        Err(error) => Some(dmsg_client::error_code(error)),
                    };
                    // Synchronous CLI calls have no durable download job for the
                    // desktop to poll. End their card only after verification.
                    self.emit("files/progress", json!({
                        "job": job, "path": upload, "done": counts.0, "total": counts.1,
                        "stage": if error.is_some() { "failed" } else { "done" }, "error": error,
                    }));
                    result?
                }
                "files/cloud_delete" => {
                    let uploads: Vec<String> = parse(params, "upload_ids")?;
                    json!({"accepted": cloud::cloud_delete(&h, &uploads).await?})
                }
                "files/cloud_usage" => to_json(&cloud::cloud_usage(&h).await?),
                "files/cloud_breakdown" => to_json(&cloud::cloud_breakdown(&h).await?),
                "files/save_shared" => {
                    let seq = number(params, "seq")?;
                    let target = folder(&mut *self.client().lock().await, &params["folder"], true)?;
                    let channel = text(params, "channel")?;
                    let mut progress = progress("save", params["channel"].clone());
                    to_json(&channel::save_shared(&h, &channel, seq, &target, &mut progress).await?)
                }
                _ => return Ok(None),
            }))
        };
        answer().await.transpose()
    }
}

/// File transfers have their own lanes: slow network I/O never delays idle lock,
/// mailbox maintenance, content sync, or local library requests.
pub(crate) async fn transfers(daemon: std::sync::Arc<Daemon>) {
    let downloads = {
        let daemon = daemon.clone();
        async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                if daemon.stopping() {
                    continue;
                }
                let h = daemon.hold();
                let ready = h
                    .with(|c| {
                        let now = dmsg_client::now_ms();
                        Ok(c.session_state().state == "unlocked"
                            && c.files_download_status()?.iter().any(|j| {
                                j.stage != "done"
                                    && (j.error.is_none() || j.retry_at.is_some_and(|at| at <= now))
                            }))
                    })
                    .await
                    .unwrap_or(false);
                if !ready {
                    continue;
                }
                let Some(_turn) = daemon.try_turn("download") else {
                    continue;
                };
                let started = std::time::Instant::now();
                let result = dmsg_client::library::fetch::run(&h, &mut |job| {
                    let mut data = to_json(job);
                    data["job"] = (if job.verify { "verify" } else { "fetch" }).into();
                    data["path"] = job.upload_id.clone().into();
                    // Live callbacks count blocks. The status snapshot supplies
                    // exact bytes, including cached and out-of-order blocks.
                    if matches!(job.stage.as_str(), "downloading" | "verifying") {
                        data.as_object_mut().expect("fetch job").remove("bytes");
                    }
                    daemon.emit("files/progress", data);
                    if matches!(job.stage.as_str(), "done" | "failed" | "retrying") {
                        crate::logs::write(
                            "files/download_result",
                            &[
                                ("upload", &job.upload_id),
                                ("stage", &job.stage),
                                ("bytes", &job.bytes),
                                ("attempt", &job.attempts),
                                ("error", &job.error.as_deref().unwrap_or("")),
                            ],
                        );
                    }
                })
                .await;
                if let Ok(run) = &result {
                    crate::logs::write(
                        "files/download",
                        &[
                            ("bytes", &run.bytes),
                            ("completed", &run.completed),
                            ("failed", &run.failed),
                            ("pending", &run.pending),
                            ("ms", &started.elapsed().as_millis()),
                        ],
                    );
                }
                daemon.note_result("download", &result);
                daemon.emit("files/changed", Value::Null);
            }
        }
    };
    let backups = async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            if daemon.stopping() {
                continue;
            }
            let ready = daemon
                .hold()
                .with(|c| {
                    let session = c.session_state();
                    let now = dmsg_client::now_ms();
                    Ok((session.state == "unlocked" || session.resident)
                        && c.files_backup_status()?
                            .iter()
                            .any(|j| j.error.is_none() || j.retry_at.is_some_and(|at| at <= now)))
                })
                .await
                .unwrap_or(false);
            if !ready {
                continue;
            }
            let Some(turn) = daemon.try_turn("backup") else {
                continue;
            };
            let started = std::time::Instant::now();
            let result = daemon.backup_pass(turn).await;
            if let Ok(run) = &result {
                crate::logs::write(
                    "files/backup",
                    &[
                        ("bytes", &run.bytes),
                        ("completed", &run.completed),
                        ("failed", &run.failed),
                        ("pending", &run.pending),
                        ("paused", &run.paused),
                        ("ms", &started.elapsed().as_millis()),
                    ],
                );
            }
            if let Ok(jobs) = daemon.hold().with(|c| c.files_backup_status()).await {
                for job in jobs.into_iter().filter(|j| j.error.is_some()) {
                    crate::logs::write(
                        "files/backup_retry",
                        &[
                            ("upload", &job.upload_id),
                            ("stage", &job.stage),
                            ("attempt", &job.attempts),
                            ("bytes", &job.bytes),
                            ("error", &job.error.as_deref().unwrap_or("")),
                            ("retry_at", &job.retry_at.unwrap_or(0)),
                        ],
                    );
                }
            }
            daemon.note_result("backup", &result);
            daemon.emit("files/changed", Value::Null);
        }
    };
    tokio::join!(backups, downloads);
}
