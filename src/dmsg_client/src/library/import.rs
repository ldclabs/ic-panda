//! Importing: one pass over the plaintext through a 1 MiB buffer, hashing
//! the whole, sniffing the type from the first bytes, sealing each chunk
//! into the blob directory and recording progress in a sealed job, so an
//! interrupted import of the same file resumes with the same key. If the
//! source changed meanwhile, the import goes on as a version of its own under
//! a new key. Images get a sealed thumbnail. The version and its file are
//! written in one transaction at the end, and the job goes.

use super::Client;
use super::catalog::{FILE, FileRecord, Origin, Version, VersionRef, validate_name};
use crate::codec::{b64, sha256, unb64};
use crate::crypto::{open_bytes, random_key, seal_bytes};
use crate::files::{BlobStore, CHUNK, FileManifest, chunk_aad, chunk_count, io, seal_chunk};
use crate::hold::Hold;
use crate::now_ms;
use crate::upload::{ChunkRef, random_hex};
use dmsg_types::{DAY, Error, Result, ensure, ensure_valid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zeroize::{Zeroize, Zeroizing};

pub(crate) const IMPORT: &str = "lib-import:";
/// The receipt of an import a nearby share writes.
const NEARBY: &str = "nearby";
/// How long an interrupted import waits for its file to come again, with the
/// chunks it stored.
const RESUME_MS: u64 = 30 * DAY;
/// Host-specific decode bounds. Oversized images still import normally;
/// only their optional thumbnail is omitted.
#[derive(Clone, Copy)]
pub struct ThumbnailBudget {
    /// Maximum compressed input retained for a thumbnail.
    pub source_bytes: u64,
    /// Maximum decoded pixel count.
    pub pixels: u64,
    /// Decoder allocation ceiling.
    pub allocation_bytes: u64,
}

impl Default for ThumbnailBudget {
    fn default() -> Self {
        Self {
            source_bytes: 64 * 1024 * 1024,
            pixels: 16_384 * 16_384,
            allocation_bytes: 512 * 1024 * 1024,
        }
    }
}

impl ThumbnailBudget {
    /// Small, optional thumbnails for mobile devices.
    pub const MOBILE: Self = Self {
        source_bytes: 8 * 1024 * 1024,
        pixels: 12_000_000,
        allocation_bytes: 48 * 1024 * 1024,
    };
}

static THUMBNAIL_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Thumbnail edge, in pixels.
const THUMBNAIL: u32 = 256;
/// Bytes sniffed for the media type.
const SNIFF: usize = 8192;
/// Progress is reported every this many chunks.
const PROGRESS_EVERY: u64 = 16;

/// An unfinished import, sealed under the local data key.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportJob {
    folder: String,
    /// The file the version joins; a new file otherwise.
    file: Option<String>,
    /// The file ID the version is sealed under: `file`, or the new file's.
    file_id: String,
    name: String,
    size: u64,
    mime: String,
    version: String,
    key: String,
    origin: Origin,
    pub(crate) chunks: Vec<ChunkRef>,
    /// SHA-256 of each sealed chunk's plaintext.
    plain: Vec<String>,
    /// When this import was started or last resumed.
    started_at: u64,
    #[serde(default)]
    receipt: Option<String>,
}

impl ImportJob {
    fn new(
        size: u64,
        name: &str,
        folder: &str,
        into: Option<String>,
        origin: Origin,
        now: u64,
    ) -> Self {
        Self {
            folder: folder.into(),
            file: into.clone(),
            file_id: into.unwrap_or_else(random_hex),
            name: name.into(),
            size,
            mime: String::new(),
            version: random_hex(),
            key: b64(&Zeroizing::new(random_key())[..]),
            origin,
            chunks: vec![],
            plain: vec![],
            started_at: now,
            receipt: None,
        }
    }

    /// Whether a nearby share writes it.
    fn nearby(&self) -> bool {
        self.receipt.as_deref() == Some(NEARBY)
    }

    fn key(&self) -> Result<Zeroizing<[u8; 32]>> {
        <[u8; 32]>::try_from(Zeroizing::new(unb64(&self.key)?).as_slice())
            .map(Zeroizing::new)
            .map_err(|_| Error::IntegrityFailed)
    }
}

/// One import's state between bounded client steps. No account key leaves
/// the client; the version key and plaintext buffers are erased on drop.
pub(crate) struct Importing {
    job: ImportJob,
    resumed: bool,
    generation: u64,
    key: Zeroizing<[u8; 32]>,
    overall: Sha256,
    image: Option<Zeroizing<Vec<u8>>>,
    budget: ThumbnailBudget,
}

impl Drop for Importing {
    fn drop(&mut self) {
        self.job.key.zeroize();
    }
}

impl Importing {
    pub(crate) async fn thumbnail_async(&mut self) -> Option<(String, Vec<u8>)> {
        let image = self.image.take()?;
        let budget = self.budget;
        let permit = THUMBNAIL_SLOTS.acquire().await.ok()?;
        let png = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            thumbnail(&image, budget).map(Zeroizing::new)
        })
        .await
        .ok()??;
        let sealed = seal_bytes(
            &self.key,
            &png,
            &thumb_aad(&self.job.file_id, &self.job.version),
        );
        Some((hex::encode(*sha256(&sealed)), sealed))
    }

    pub(crate) fn digest_hex(&self) -> String {
        hex::encode(self.overall.clone().finalize())
    }

    /// Decode and seal a thumbnail without holding the client.
    fn thumbnail(&self) -> Option<(String, Vec<u8>)> {
        let png = self
            .image
            .as_deref()
            .and_then(|bytes| thumbnail(bytes, self.budget))?;
        let sealed = seal_bytes(
            &self.key,
            &png,
            &thumb_aad(&self.job.file_id, &self.job.version),
        );
        Some((hex::encode(*sha256(&sealed)), sealed))
    }
}

/// What an import produced.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    /// The file.
    pub file: super::FileView,
    /// The new version.
    pub version: String,
    /// An interrupted import was resumed.
    pub resumed: bool,
    /// Files, not in the trash, that already hold these bytes.
    pub duplicate_of: Vec<String>,
}

pub(crate) fn thumb_aad<'a>(
    file_id: &'a str,
    version: &'a str,
) -> (&'static str, &'a str, &'a str) {
    ("dmsg/file-thumb/1", file_id, version)
}

/// A media type from the first bytes, else from the name's extension.
pub(crate) fn sniff(head: &[u8], name: &str) -> String {
    if let Some(kind) = infer::get(head) {
        return kind.mime_type().into();
    }
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match extension.as_deref() {
        Some("txt" | "log") => "text/plain",
        Some("md" | "markdown") => "text/markdown",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("ts") => "text/typescript",
        Some("rs") => "text/x-rust",
        Some("py") => "text/x-python",
        Some("json") => "application/json",
        Some("toml") => "application/toml",
        Some("yaml" | "yml") => "application/yaml",
        Some("xml") => "application/xml",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
    .into()
}

/// Read up to the buffer's length.
pub(crate) fn fill(reader: &mut dyn Read, buffer: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]).map_err(io)? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// A 256 px PNG thumbnail of an image, if it decodes.
fn thumbnail(bytes: &[u8], budget: ThumbnailBudget) -> Option<Vec<u8>> {
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if u64::from(width) * u64::from(height) > budget.pixels {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(budget.allocation_bytes);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let small = decoded.thumbnail(THUMBNAIL, THUMBNAIL);
    let mut out = std::io::Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

impl Client {
    /// Limit optional image work without lowering the file-content limit.
    pub fn set_thumbnail_budget(&mut self, budget: ThumbnailBudget) {
        self.thumbnail_budget = budget;
    }

    /// Let `cancel` stop the imports that follow, until it is taken away
    /// with `None`. A stopped import leaves nothing: its job and chunks go.
    pub fn files_import_cancel(&mut self, cancel: Option<Arc<AtomicBool>>) {
        self.import_cancel = cancel;
    }

    /// Import the file at `path` into `folder`. A file of the same name
    /// there takes it as a new version, unless `keep_both` names the import
    /// `name (2)` and so on. An interrupted import of the same file resumes.
    ///
    /// # Errors
    /// Returns `Error::QuotaExceeded` beyond `files_max_bytes`,
    /// `Error::NotFound` for an unknown folder and `Error::IntegrityFailed`
    /// when the file changes while it is read.
    pub fn files_import(
        &mut self,
        path: &Path,
        folder: &str,
        keep_both: bool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Imported> {
        ensure_valid(path.is_absolute(), "path")?;
        let metadata = std::fs::metadata(path).map_err(io)?;
        ensure_valid(metadata.is_file(), "path")?;
        ensure(
            metadata.len() <= self.config.files_max_bytes,
            Error::QuotaExceeded,
        )?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| dmsg_types::invalid("name"))?
            .to_string();
        validate_name(&name)?;
        let (into, name) = {
            let catalog = self.catalog()?;
            catalog.live_folder(folder)?;
            match keep_both {
                true => (None, catalog.free_name(folder, &name)),
                false => (catalog.find(folder, &name), name),
            }
        };
        let mut file = std::fs::File::open(path).map_err(io)?;
        self.import_stream(
            &mut file,
            metadata.len(),
            &name,
            folder,
            into,
            Origin::Imported,
            progress,
        )
    }

    /// Import `size` bytes from `reader` as a new version of `into`, else
    /// as a new file `name` in `folder`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn import_stream(
        &mut self,
        reader: &mut dyn Read,
        size: u64,
        name: &str,
        folder: &str,
        into: Option<String>,
        origin: Origin,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Imported> {
        let mut importing = self.import_start(size, name, folder, into, origin)?;
        let count = chunk_count(size);
        let mut buffer = Zeroizing::new(vec![0u8; CHUNK]);
        for index in 0..count {
            self.import_check(&importing)?;
            let length = fill(reader, &mut buffer)?;
            let checkpoint =
                index == 0 || (index + 1).is_multiple_of(PROGRESS_EVERY) || index + 1 == count;
            self.import_part_checkpoint(&mut importing, index, &buffer[..length], checkpoint)?;
            if checkpoint {
                progress(index + 1, count);
            }
        }
        ensure(fill(reader, &mut buffer[..1])? == 0, Error::IntegrityFailed)?;
        let thumbnail = importing.thumbnail();
        self.import_finish(importing, thumbnail)
    }

    pub(super) fn import_start(
        &mut self,
        size: u64,
        name: &str,
        folder: &str,
        into: Option<String>,
        origin: Origin,
    ) -> Result<Importing> {
        ensure(size <= self.config.files_max_bytes, Error::QuotaExceeded)?;
        validate_name(name)?;
        self.catalog()?.live_folder(folder)?;
        if let Some(file) = &into {
            let record = self.file_record(file)?;
            ensure_valid(
                record.folder == folder && record.trashed_at.is_none(),
                "file",
            )?;
        }
        let (job, resumed) = match self.import_job(folder, name, size, into.as_deref(), &origin)? {
            Some(mut job) => {
                // Maintenance can run between chunks, including while we
                // recheck a prefix that was saved more than a month ago.
                job.started_at = now_ms();
                (job, true)
            }
            None => (
                ImportJob::new(size, name, folder, into, origin, now_ms()),
                false,
            ),
        };
        self.import_open(job, resumed)
    }

    /// Record `job` so its chunks are kept, and hold its version key.
    fn import_open(&mut self, job: ImportJob, resumed: bool) -> Result<Importing> {
        let job_key = format!("{IMPORT}{}", job.version);
        self.workspace.put_private(self.keys()?, &job_key, &job)?;
        let key = job.key()?;
        Ok(Importing {
            job,
            resumed,
            generation: self.session_generation,
            key,
            overall: Sha256::new(),
            image: None,
            budget: self.thumbnail_budget,
        })
    }

    fn import_check(&mut self, importing: &Importing) -> Result<()> {
        self.keys()?;
        ensure(
            self.session_generation == importing.generation,
            Error::Locked,
        )?;
        if self
            .import_cancel
            .as_ref()
            .is_some_and(|cancel| cancel.load(Ordering::Relaxed))
        {
            self.workspace
                .delete_private(&format!("{IMPORT}{}", importing.job.version))?;
            self.collect_blobs()?;
            return Err(Error::Unavailable("import cancelled".into()));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn import_part(
        &mut self,
        importing: &mut Importing,
        index: u64,
        plaintext: &[u8],
    ) -> Result<()> {
        self.import_part_checkpoint(importing, index, plaintext, true)
    }

    pub(crate) fn import_part_checkpoint(
        &mut self,
        importing: &mut Importing,
        index: u64,
        plaintext: &[u8],
        checkpoint: bool,
    ) -> Result<()> {
        self.import_check(importing)?;
        let length = plaintext.len();
        let count = chunk_count(importing.job.size);
        let expected = (importing.job.size - index * CHUNK as u64).min(CHUNK as u64);
        ensure(length as u64 == expected, Error::IntegrityFailed)?;
        let plain = hex::encode(*sha256(plaintext));
        if importing
            .job
            .plain
            .get(index as usize)
            .is_some_and(|p| *p != plain)
        {
            self.import_changed(importing, index)?;
        }
        let job = &mut importing.job;
        if index == 0 {
            let mime = sniff(&plaintext[..length.min(SNIFF)], &job.name);
            ensure(
                job.mime.is_empty() || job.mime == mime,
                Error::IntegrityFailed,
            )?;
            job.mime = mime;
            if job.mime.starts_with("image/") && job.size <= importing.budget.source_bytes {
                importing.image = Some(Zeroizing::new(Vec::with_capacity(job.size as usize)));
            }
        }
        if let Some(image) = importing.image.as_mut() {
            image.extend_from_slice(plaintext);
        }
        importing.overall.update(plaintext);
        if let Some(stored) = job.chunks.get(index as usize) {
            ensure(
                self.blobs()?.has_chunk(&stored.digest)?,
                Error::IntegrityFailed,
            )?;
        } else {
            let (sealed, digest) = seal_chunk(
                &importing.key,
                &job.file_id,
                &job.version,
                index,
                count,
                plaintext,
            );
            self.blobs()?.put_chunk(&digest, &sealed)?;
            job.chunks.push(ChunkRef {
                digest,
                size: length as u64,
            });
            job.plain.push(plain);
            if checkpoint && !job.nearby() {
                self.workspace.put_private(
                    self.keys()?,
                    &format!("{IMPORT}{}", job.version),
                    &job,
                )?;
            }
        }
        Ok(())
    }

    /// The source of a resumed import differs from chunk `index` on. What was
    /// read again before it is the same, so it moves to a version of its own,
    /// whose key has sealed nothing else, and the old attempt goes.
    fn import_changed(&mut self, importing: &mut Importing, index: u64) -> Result<()> {
        let old = &importing.job;
        let count = chunk_count(old.size);
        let mut job = ImportJob::new(
            old.size,
            &old.name,
            &old.folder,
            old.file.clone(),
            old.origin.clone(),
            now_ms(),
        );
        job.receipt = old.receipt.clone();
        if index > 0 {
            job.mime = old.mime.clone();
        }
        let key = job.key()?;
        for (index, chunk) in (0..index).zip(&old.chunks) {
            let sealed = self
                .blobs()?
                .chunk(&chunk.digest)?
                .ok_or(Error::IntegrityFailed)?;
            let plain = open_bytes(
                &importing.key,
                &sealed,
                &chunk_aad(&old.file_id, &old.version, index, count, chunk.size),
            )?;
            let (sealed, digest) =
                seal_chunk(&key, &job.file_id, &job.version, index, count, &plain);
            self.blobs()?.put_chunk(&digest, &sealed)?;
            job.chunks.push(ChunkRef {
                digest,
                size: chunk.size,
            });
        }
        job.plain = old.plain[..index as usize].to_vec();
        self.workspace.store.atomic(|_| {
            self.workspace
                .put_private(self.keys()?, &format!("{IMPORT}{}", job.version), &job)?;
            self.workspace
                .delete_private(&format!("{IMPORT}{}", old.version))
        })?;
        importing.job.key.zeroize();
        importing.job = job;
        importing.key = key;
        importing.resumed = false;
        self.collect_blobs()?;
        Ok(())
    }

    pub(crate) fn import_finish(
        &mut self,
        mut importing: Importing,
        thumbnail: Option<(String, Vec<u8>)>,
    ) -> Result<Imported> {
        self.import_check(&importing)?;
        let job = &mut importing.job;
        // Existing files keep a rename, move or metadata edit made while
        // their new version was read. A new file still needs its name free.
        if let Some(id) = &job.file {
            let current = self.file_record(id)?;
            ensure(current.trashed_at.is_none(), Error::VersionConflict)?;
            self.catalog()?.live_folder(&current.folder)?;
        } else {
            let catalog = self.catalog()?;
            catalog.live_folder(&job.folder)?;
            ensure(
                catalog.find(&job.folder, &job.name).is_none(),
                Error::VersionConflict,
            )?;
        }
        let now = now_ms();
        let size = job.size;
        let file_id = job.file_id.clone();
        let job_key = format!("{IMPORT}{}", job.version);
        if size == 0 {
            job.mime = sniff(&[], &job.name);
        }
        let digest = hex::encode(importing.overall.clone().finalize());
        let thumbnail = if let Some((digest, sealed)) = thumbnail {
            self.blobs()?.put_chunk(&digest, &sealed)?;
            Some(digest)
        } else {
            None
        };
        let version = Version {
            mime: Some(job.mime.clone()),
            size,
            sha256: digest.clone(),
            created_at: now,
            device: hex::encode(*self.workspace.meta.device_id),
            origin: job.origin.clone(),
            key: job.key.clone(),
            chunks: job.chunks.clone(),
            thumbnail,
            local: true,
            backup: None,
        };
        let mut file = match &job.file {
            Some(id) => self.file_record(id)?,
            None => FileRecord {
                folder: job.folder.clone(),
                name: job.name.clone(),
                mime: job.mime.clone(),
                tags: vec![],
                note: String::new(),
                starred: false,
                created_at: now,
                updated_at: now,
                current: String::new(),
                versions: vec![],
                trashed_at: None,
            },
        };
        file.mime = job.mime.clone();
        file.current = job.version.clone();
        file.updated_at = now;
        file.versions.push(VersionRef {
            id: job.version.clone(),
            size,
            sha256: digest.clone(),
            created_at: now,
        });
        self.workspace.store.atomic(|_| {
            self.save_version(&file_id, &job.version, &version)?;
            self.workspace
                .put_private(self.keys()?, &format!("{FILE}{file_id}"), &file)?;
            if let Some(receipt) = job.receipt.as_ref().filter(|r| r.as_str() != NEARBY) {
                self.workspace.put_private(
                    self.keys()?,
                    &format!("lib-import-complete:{receipt}"),
                    &(file_id.clone(), job.version.clone()),
                )?;
            }
            self.workspace.delete_private(&job_key)
        })?;
        self.catalog()?.put_file(&file_id, file);
        let duplicate_of = self.files_with_digest(&digest, &file_id)?;
        let view = self.files_show(&file_id)?.file;
        Ok(Imported {
            file: view,
            version: job.version.clone(),
            resumed: importing.resumed,
            duplicate_of,
        })
    }

    /// Start receiving a stranger's nearby file into `folder` without merging
    /// into an existing same-named file. It never resumes an unfinished
    /// import, and no import resumes it: the sender is gone with the connection.
    pub(crate) fn nearby_import_start(
        &mut self,
        size: u64,
        raw_name: &str,
        folder: &str,
    ) -> Result<Importing> {
        ensure(size <= self.config.files_max_bytes, Error::QuotaExceeded)?;
        let catalog = self.catalog()?;
        catalog.live_folder(folder)?;
        let name = catalog.free_name(folder, &super::catalog::safe_name(raw_name));
        validate_name(&name)?;
        let mut job = ImportJob::new(size, &name, folder, None, Origin::Imported, now_ms());
        job.receipt = Some(NEARBY.into());
        self.import_open(job, false)
    }

    /// Remove an unfinished nearby import job and collect its unreferenced chunks.
    pub(crate) fn nearby_import_abort(&mut self, importing: Importing) {
        let key = format!("{IMPORT}{}", importing.job.version);
        let _ = self.workspace.delete_private(&key);
        let _ = self.collect_blobs();
    }

    /// Drop the nearby imports started before `before` with their chunks: a
    /// transfer stopped by a cancel, a lock or a quit leaves its import behind.
    pub(crate) fn nearby_import_sweep(&mut self, before: u64) -> Result<()> {
        self.import_sweep(|job| job.nearby() && job.started_at < before)
    }

    /// Drop the imports nothing will finish any more: a nearby receive, which
    /// never resumes, a day after it began, and any other after [`RESUME_MS`].
    pub(crate) fn abandoned_import_sweep(&mut self, now: u64) -> Result<()> {
        self.import_sweep(|job| {
            let keep = if job.nearby() { DAY } else { RESUME_MS };
            job.started_at < now.saturating_sub(keep)
        })
    }

    fn import_sweep(&mut self, stale: impl Fn(&ImportJob) -> bool) -> Result<()> {
        let mut dropped = false;
        for job in self.import_jobs()? {
            if stale(&job) {
                self.workspace
                    .delete_private(&format!("{IMPORT}{}", job.version))?;
                dropped = true;
            }
        }
        if dropped {
            self.collect_blobs()?;
        }
        Ok(())
    }

    /// The unfinished import of this file into this place.
    fn import_job(
        &self,
        folder: &str,
        name: &str,
        size: u64,
        into: Option<&str>,
        origin: &Origin,
    ) -> Result<Option<ImportJob>> {
        for key in self.workspace.store.sealed_keys(IMPORT)? {
            let job: Option<ImportJob> = self.workspace.private(self.keys()?, &key)?;
            if let Some(job) = job.filter(|j| {
                j.folder == folder
                    && j.name == name
                    && j.size == size
                    && j.file.as_deref() == into
                    && &j.origin == origin
                    && !j.nearby()
            }) {
                return Ok(Some(job));
            }
        }
        Ok(None)
    }

    /// Every unfinished import.
    pub(crate) fn import_jobs(&self) -> Result<Vec<ImportJob>> {
        let mut jobs = Vec::new();
        for key in self.workspace.store.sealed_keys(IMPORT)? {
            if let Some(job) = self.workspace.private::<ImportJob>(self.keys()?, &key)? {
                jobs.push(job);
            }
        }
        Ok(jobs)
    }

    /// Open a version's sealed thumbnail, if its chunk is still here.
    pub(crate) fn open_thumbnail(
        &self,
        manifest: &FileManifest,
        digest: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let Some(sealed) = self.blobs()?.chunk(digest)? else {
            return Ok(None);
        };
        let key = manifest.file_key()?;
        Ok(Some(open_bytes(
            &key,
            &sealed,
            &thumb_aad(&manifest.id, &manifest.version),
        )?))
    }

    /// Import the folder at `path` as a folder of the same name in
    /// `folder`, its ordinary files and folders within, as
    /// [`Self::files_import`] does; returns what each file produced. An
    /// existing folder of that name takes the files, unless `keep_both`
    /// names the new one `name (2)` and so on.
    ///
    /// # Errors
    /// As [`Self::files_import`]; the first failure stops the walk.
    pub fn files_import_dir(
        &mut self,
        path: &Path,
        folder: &str,
        keep_both: bool,
        progress: &mut dyn FnMut(&Path, u64, u64),
    ) -> Result<Vec<Imported>> {
        ensure_valid(path.is_absolute() && path.is_dir(), "path")?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| dmsg_types::invalid("name"))?;
        let name = match keep_both {
            true => self.catalog()?.free_folder_name(folder, name),
            false => name.to_string(),
        };
        let folder = &self.files_mkdir(folder, &name)?.id;
        let mut imported = Vec::new();
        for (child, is_dir) in directory_entries(path)? {
            if is_dir {
                imported.extend(self.files_import_dir(&child, folder, keep_both, progress)?);
            } else {
                let mut report = |done, total| progress(&child, done, total);
                imported.push(self.files_import(&child, folder, keep_both, &mut report)?);
            }
        }
        Ok(imported)
    }
}

/// Import a local file in bounded steps, releasing the client between chunks.
/// # Errors
/// As [`Client::files_import`]; locking or changing accounts stops the import.
pub async fn file<H: Hold>(
    h: &H,
    path: &Path,
    folder: &str,
    keep_both: bool,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Imported> {
    file_once(h, path, folder, keep_both, None, progress).await
}

/// Import with a host-owned stable receipt, so a lost completion cannot create
/// a second library entry. The receipt is local to the unlocked account.
pub async fn file_once<H: Hold>(
    h: &H,
    path: &Path,
    folder: &str,
    keep_both: bool,
    receipt: Option<&str>,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Imported> {
    if let Some(receipt) = receipt {
        ensure_valid(
            receipt.len() == 64 && receipt.bytes().all(|b| b.is_ascii_hexdigit()),
            "import receipt",
        )?;
        let completed = h
            .with(|c| {
                let found: Option<(String, String)> = c
                    .workspace
                    .private(c.keys()?, &format!("lib-import-complete:{receipt}"))?;
                found
                    .map(|(id, version)| {
                        Ok(Imported {
                            file: c.files_show(&id)?.file,
                            version,
                            resumed: true,
                            duplicate_of: vec![],
                        })
                    })
                    .transpose()
            })
            .await?;
        if let Some(result) = completed {
            return Ok(result);
        }
    }
    ensure_valid(path.is_absolute(), "path")?;
    let metadata = std::fs::metadata(path).map_err(io)?;
    ensure_valid(metadata.is_file(), "path")?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| dmsg_types::invalid("name"))?;
    let size = metadata.len();
    let mut importing = h
        .with(|c| {
            let catalog = c.catalog()?;
            catalog.live_folder(folder)?;
            let (into, name) = if keep_both {
                (None, catalog.free_name(folder, name))
            } else {
                (catalog.find(folder, name), name.to_owned())
            };
            let mut started = c.import_start(size, &name, folder, into, Origin::Imported)?;
            started.job.receipt = receipt.map(str::to_owned);
            c.workspace.put_private(
                c.keys()?,
                &format!("{IMPORT}{}", started.job.version),
                &started.job,
            )?;
            Ok(started)
        })
        .await?;
    let blobs = h.with(|c| Ok(c.blobs()?.clone())).await?;
    let mut reader = std::fs::File::open(path).map_err(io)?;
    let count = chunk_count(size);
    let mut buffer = Zeroizing::new(vec![0u8; CHUNK]);
    for index in 0..count {
        let length = fill(&mut reader, &mut buffer)?;
        let checkpoint =
            index == 0 || (index + 1).is_multiple_of(PROGRESS_EVERY) || index + 1 == count;
        import_part_unlocked(
            h,
            &blobs,
            &mut importing,
            index,
            Zeroizing::new(buffer[..length].to_vec()),
            checkpoint,
        )
        .await?;
        if checkpoint {
            progress(index + 1, count);
        }
    }
    ensure(
        fill(&mut reader, &mut buffer[..1])? == 0,
        Error::IntegrityFailed,
    )?;
    let thumbnail = importing.thumbnail_async().await;
    h.with(|c| c.import_finish(importing, thumbnail)).await
}

/// Import bytes already in memory as a new file, without a plaintext copy on disk.
/// # Errors
/// As [`file`].
pub(crate) async fn bytes<H: Hold>(
    h: &H,
    name: &str,
    content: &[u8],
    folder: &str,
) -> Result<Imported> {
    let mut importing = h
        .with(|c| {
            let catalog = c.catalog()?;
            catalog.live_folder(folder)?;
            let name = catalog.free_name(folder, &super::catalog::safe_name(name));
            c.import_start(content.len() as u64, &name, folder, None, Origin::Imported)
        })
        .await?;
    let blobs = h.with(|c| Ok(c.blobs()?.clone())).await?;
    let count = chunk_count(content.len() as u64);
    for (index, part) in content.chunks(CHUNK).enumerate() {
        let index = index as u64;
        let checkpoint =
            index == 0 || (index + 1).is_multiple_of(PROGRESS_EVERY) || index + 1 == count;
        import_part_unlocked(
            h,
            &blobs,
            &mut importing,
            index,
            Zeroizing::new(part.to_vec()),
            checkpoint,
        )
        .await?;
    }
    let thumbnail = importing.thumbnail_async().await;
    h.with(|c| c.import_finish(importing, thumbnail)).await
}

/// Re-encrypt a verified shared manifest without assembling its plaintext
/// into one allocation or publishing a partially verified library version.
/// # Errors
/// As [`file`].
pub(crate) async fn from_manifest<H: Hold>(
    h: &H,
    manifest: &crate::files::FileManifest,
    folder: &str,
    origin: Origin,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Imported> {
    let name = super::catalog::safe_name(&manifest.name);
    let importing = h
        .with(|c| {
            let into = c.catalog()?.find(folder, &name);
            c.import_start(manifest.size, &name, folder, into, origin)
        })
        .await?;
    let read =
        |c: &mut Client, index| crate::files::read_chunk(&c.workspace.store, manifest, index);
    reseal(h, manifest, importing, read, progress).await
}

/// Re-encrypt a file a stranger sent, its chunks in the library's blobs. It
/// never joins a file already here: two senders' files of one name stay apart.
/// # Errors
/// As [`file`].
pub(crate) async fn from_received<H: Hold>(
    h: &H,
    manifest: &crate::files::FileManifest,
    folder: &str,
    origin: Origin,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Imported> {
    let importing = h
        .with(|c| {
            let catalog = c.catalog()?;
            catalog.live_folder(folder)?;
            let name = catalog.free_name(folder, &super::catalog::safe_name(&manifest.name));
            c.import_start(manifest.size, &name, folder, None, origin)
        })
        .await?;
    let read = |c: &mut Client, index| crate::files::read_chunk(c.blobs()?, manifest, index);
    reseal(h, manifest, importing, read, progress).await
}

async fn reseal<H: Hold>(
    h: &H,
    manifest: &crate::files::FileManifest,
    mut importing: Importing,
    read: impl Fn(&mut Client, u64) -> Result<Zeroizing<Vec<u8>>> + Sync,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<Imported> {
    let blobs = h.with(|c| Ok(c.blobs()?.clone())).await?;
    let count = chunk_count(manifest.size);
    for index in 0..count {
        let plain = h.with(|c| read(c, index)).await?;
        let checkpoint =
            index == 0 || (index + 1).is_multiple_of(PROGRESS_EVERY) || index + 1 == count;
        import_part_unlocked(h, &blobs, &mut importing, index, plain, checkpoint).await?;
        progress(index + 1, count);
    }
    ensure(
        hex::encode(importing.overall.clone().finalize()) == manifest.sha256,
        Error::IntegrityFailed,
    )?;
    let thumbnail = importing.thumbnail_async().await;
    h.with(|c| c.import_finish(importing, thumbnail)).await
}

/// Seal and persist one chunk outside the `Client` mutex on the blocking pool,
/// acquiring `Client` only for quick session/cancellation checks and periodic
/// 16-chunk SQLite resume checkpoints.
pub(crate) async fn import_part_unlocked<H: Hold>(
    h: &H,
    blobs: &super::blobs::Blobs,
    importing: &mut Importing,
    index: u64,
    plaintext: Zeroizing<Vec<u8>>,
    checkpoint: bool,
) -> Result<()> {
    h.with(|c| c.import_check(importing)).await?;
    let length = plaintext.len();
    let count = chunk_count(importing.job.size);
    let expected = (importing.job.size - index * CHUNK as u64).min(CHUNK as u64);
    ensure(length as u64 == expected, Error::IntegrityFailed)?;
    let plain = hex::encode(*sha256(&plaintext));
    if importing
        .job
        .plain
        .get(index as usize)
        .is_some_and(|p| *p != plain)
    {
        return h
            .with(|c| c.import_part_checkpoint(importing, index, &plaintext, checkpoint))
            .await;
    }
    if index == 0 {
        let mime = sniff(&plaintext[..length.min(SNIFF)], &importing.job.name);
        ensure(
            importing.job.mime.is_empty() || importing.job.mime == mime,
            Error::IntegrityFailed,
        )?;
        importing.job.mime = mime;
        if importing.job.mime.starts_with("image/")
            && importing.job.size <= importing.budget.source_bytes
        {
            importing.image = Some(Zeroizing::new(Vec::with_capacity(
                importing.job.size as usize,
            )));
        }
    }
    if let Some(image) = importing.image.as_mut() {
        image.extend_from_slice(&plaintext);
    }
    importing.overall.update(&plaintext);
    if let Some(stored) = importing.job.chunks.get(index as usize) {
        let digest = stored.digest.clone();
        let blobs = blobs.clone();
        let exists = tokio::task::spawn_blocking(move || blobs.has_chunk(&digest))
            .await
            .map_err(|_| Error::Unavailable("import worker".into()))??;
        ensure(exists, Error::IntegrityFailed)?;
        return Ok(());
    }
    let key = importing.key.clone();
    let file_id = importing.job.file_id.clone();
    let version = importing.job.version.clone();
    let blobs_writer = blobs.clone();
    let digest = tokio::task::spawn_blocking(move || -> Result<String> {
        let (sealed, digest) = seal_chunk(&key, &file_id, &version, index, count, &plaintext);
        blobs_writer.put_chunk(&digest, &sealed)?;
        Ok(digest)
    })
    .await
    .map_err(|_| Error::Unavailable("import worker".into()))??;
    importing.job.chunks.push(ChunkRef {
        digest,
        size: length as u64,
    });
    importing.job.plain.push(plain);
    if checkpoint && !importing.job.nearby() {
        let version = importing.job.version.clone();
        let snapshot = importing.job.clone();
        h.with(|c| {
            c.import_check(importing)?;
            c.workspace
                .put_private(c.keys()?, &format!("{IMPORT}{version}"), &snapshot)
        })
        .await?;
    }
    Ok(())
}

/// Import a directory while yielding between files and chunks.
/// # Errors
/// As [`file`].
pub async fn directory<H: Hold>(
    h: &H,
    path: &Path,
    parent: &str,
    keep_both: bool,
    progress: &mut (dyn FnMut(&Path, u64, u64) + Send),
) -> Result<Vec<Imported>> {
    ensure_valid(path.is_absolute() && path.is_dir(), "path")?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| dmsg_types::invalid("name"))?;
    let folder = h
        .with(|c| {
            let name = if keep_both {
                c.catalog()?.free_folder_name(parent, name)
            } else {
                name.to_owned()
            };
            Ok(c.files_mkdir(parent, &name)?.id)
        })
        .await?;
    let mut imported = Vec::new();
    for (child, is_dir) in directory_entries(path)? {
        if is_dir {
            imported.extend(Box::pin(directory(h, &child, &folder, keep_both, progress)).await?);
        } else {
            let mut report = |done, total| progress(&child, done, total);
            imported.push(file(h, &child, &folder, keep_both, &mut report).await?);
        }
    }
    Ok(imported)
}

fn directory_entries(path: &Path) -> Result<Vec<(std::path::PathBuf, bool)>> {
    let mut entries: Vec<_> = std::fs::read_dir(path)
        .map_err(io)?
        .collect::<std::io::Result<_>>()
        .map_err(io)?;
    entries.sort_by_key(|e| e.file_name());
    let mut children = Vec::new();
    for entry in entries {
        let kind = entry.file_type().map_err(io)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini") || name.starts_with("._") {
            continue;
        }
        if kind.is_dir() || kind.is_file() {
            children.push((entry.path(), kind.is_dir()));
        }
    }
    Ok(children)
}

#[cfg(test)]
mod mobile_tests {
    use super::*;

    #[test]
    fn maintenance_keeps_the_chunks_of_a_resumed_import() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let old = now_ms() - RESUME_MS - DAY;
        let job = ImportJob::new(1, "file", "root", None, Origin::Imported, old);
        let mut first = c.import_open(job, false).unwrap();
        c.import_part(&mut first, 0, b"x").unwrap();
        drop(first);

        let mut resumed = c
            .import_start(1, "file", "root", None, Origin::Imported)
            .unwrap();
        assert!(resumed.resumed);
        c.files_maintain(now_ms()).unwrap();
        c.import_part(&mut resumed, 0, b"x").unwrap();
        let done = c.import_finish(resumed, None).unwrap();
        assert_eq!(
            &*c.files_chunk(&done.file.id, &done.version, 0).unwrap(),
            b"x"
        );
    }

    #[tokio::test]
    async fn completed_import_receipt_survives_a_lost_response() {
        let dir = crate::testing::TempDir::new();
        let source = dir.0.join("original.txt");
        std::fs::write(&source, b"selected bytes").unwrap();
        let mut c = crate::testing::unlocked(&dir.0.join("workspace"), false, None);
        let receipt = "ab".repeat(32);
        let first = file_once(
            &c.cooperative_hold(),
            &source,
            "root",
            true,
            Some(&receipt),
            &mut |_, _| {},
        )
        .await
        .unwrap();
        let again = file_once(
            &c.cooperative_hold(),
            &source,
            "root",
            true,
            Some(&receipt),
            &mut |_, _| {},
        )
        .await
        .unwrap();
        assert_eq!(first.file.id, again.file.id);
        assert_eq!(first.version, again.version);
        assert_eq!(c.files_list("root", false).unwrap().files.len(), 1);
        c.lock();
        assert!(
            file_once(
                &c.cooperative_hold(),
                &source,
                "root",
                true,
                Some(&receipt),
                &mut |_, _| {}
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn thumbnail_pixel_budget_skips_optional_work_without_rejecting_the_file() {
        let image = image::DynamicImage::new_rgb8(200, 200);
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let bytes = out.into_inner();
        assert!(
            thumbnail(
                &bytes,
                ThumbnailBudget {
                    pixels: 100,
                    ..ThumbnailBudget::MOBILE
                }
            )
            .is_none()
        );
        assert!(thumbnail(&bytes, ThumbnailBudget::MOBILE).is_some());
    }
}
