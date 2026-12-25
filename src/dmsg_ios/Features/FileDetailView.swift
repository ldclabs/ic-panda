import SwiftUI
import QuickLook
import UniformTypeIdentifiers
@preconcurrency import DMsgCore

struct FileDetailDestination: View {
    let id: String
    var version: String? = nil
    var fromFullscreen = false
    @Environment(SessionModel.self) private var model
    @State private var details: LibraryDetails?
    @State private var failure: String?
    @State private var loading = true
    var body: some View {
        Group {
            if let details {
                if details.file.trashedAt != nil {
                    List {
                        Text("This file is in Trash. Restore it before opening it.")
                        NavigationLink("Trash") { FileTrashView() }
                    }.privateScreen().navigationTitle("File")
                } else if let version {
                    if let item = details.versions.first(where: { $0.id == version }) {
                        destination(item.file(in: details.file), historical: !item.current)
                    } else { ContentUnavailableView("File not available on this device", systemImage: "doc.badge.ellipsis") }
                } else { destination(details.file, historical: false) }
            } else {
                List {
                    if loading { ProgressView("Loading…") }
                    if let failure { FileInlineFailure(message: failure, working: loading) { Task { await load() } } }
                }.privateScreen().navigationTitle("File")
            }
        }.task(id: model.filesRevision) { await load() }
    }

    private func load() async {
        let stamp = model.epoch; loading = true; failure = nil; defer { loading = false }
        do {
            let value = try await model.fileDetails(id)
            guard stamp == model.epoch, !Task.isCancelled else { return }; details = value
        } catch { if stamp == model.epoch, !Task.isCancelled { failure = model.fileFailureMessage(error) } }
    }

    @ViewBuilder
    private func destination(_ file: LibraryFile, historical: Bool) -> some View {
        if fromFullscreen {
            let rendered = PreviewFilterLogic.classify(mime: file.mime, name: file.name) != .unsupported
            FileDetailView(file: file, historical: historical, previewed: rendered)
        } else {
            FileScreen(file: file, historical: historical)
        }
    }
}

/// The decrypted copy behind a preview. It closes when the screen holding it goes
/// away by any route, and stays open while another screen is pushed on top.
final class OpenedFile: @unchecked Sendable {
    let url: URL
    let version: String
    private let lock = NSLock()
    private var nonce: String?
    private var engine: MobileEngine?

    init(url: URL, version: String, nonce: String?, engine: MobileEngine?) {
        self.url = url; self.version = version; self.nonce = nonce; self.engine = engine
    }

    static func open(id: String, version: String, engine: MobileEngine) async throws -> OpenedFile {
        struct Opened: Decodable { let path: String; let nonce: String }
        let result = try await coreOperation { try await engine.openFile(id: id, version: version, operation: $0) }
        // Decoded even when cancelled, so that the returned object closes what the core opened.
        let value = try JSONDecoder().decode(Opened.self, from: Data(result.json.utf8))
        let file = OpenedFile(url: URL(fileURLWithPath: value.path), version: version, nonce: value.nonce, engine: engine)
        try FileManager.default.setAttributes([.protectionKey: FileProtectionType.complete], ofItemAtPath: file.url.path)
        return file
    }

    func close() {
        let pair: (String, MobileEngine)? = lock.withLock {
            guard let nonce, let engine else { return nil }
            self.nonce = nil
            self.engine = nil
            return (nonce, engine)
        }
        guard let (nonce, engine) = pair else { return }
        Task { try? await engine.closeFile(nonce: nonce) }
    }

    deinit {
        close()
    }
}

/// Opening a file shows the file. Its details and management are one step further.
struct FileScreen: View {
    let file: LibraryFile
    var historical = false
    @Environment(SessionModel.self) private var model
    @State private var opened: OpenedFile?
    @State private var unavailable = false
    @State private var confirmShare = false
    @State private var sharing = false
    @State private var showingDetails = false
    private static let maxPreviewBytes: UInt64 = 200 * 1024 * 1024

    private var previews: Bool {
        #if DEBUG
        if model.uiTesting && !ProcessInfo.processInfo.arguments.contains("--ui-files-preview") { return false }
        #endif
        return file.canOpen && !unavailable && file.size <= Self.maxPreviewBytes && filePreviewable(file.mime)
    }

    var body: some View {
        if previews {
            Group {
                if let opened { EmbeddedPreview(url: opened.url).ignoresSafeArea(edges: .bottom).accessibilityIdentifier("file.preview") }
                else { ProgressView("Loading…").frame(maxWidth: .infinity, maxHeight: .infinity) }
            }.privateScreen().navigationTitle(file.name).navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItemGroup(placement: .primaryAction) {
                        Button("Share to another app", systemImage: "square.and.arrow.up") { confirmShare = true }
                            .disabled(opened == nil).accessibilityIdentifier("file.share")
                            .confirmationDialog("Share to another app", isPresented: $confirmShare, titleVisibility: .visible) {
                                Button("Share to another app") { sharing = true }
                            } message: { Text("Shared copies leave dMsg's protection and cannot be recalled.") }
                        Button("File details", systemImage: "info.circle") { showingDetails = true }.accessibilityIdentifier("file.details")
                    }
                }
                .navigationDestination(isPresented: $showingDetails) { FileDetailView(file: file, historical: historical, previewed: true) }
                .sheet(isPresented: $sharing) { if let opened { ShareSheet(items: [opened.url]) } }
                .task(id: "\(file.id):\(file.current):\(file.canOpen):\(model.concealed)") { await open() }
                .onChange(of: model.concealed) { _, concealed in
                    if concealed { sharing = false; confirmShare = false; closeOpened() }
                }
                .onChange(of: model.epoch) { _, _ in
                    sharing = false; confirmShare = false; closeOpened()
                }
                .onDisappear {
                    if !sharing && !showingDetails { closeOpened() }
                }
        } else { FileDetailView(file: file, historical: historical) }
    }

    private func closeOpened() {
        let previous = opened
        opened = nil
        previous?.close()
    }

    private func open() async {
        if model.concealed || !previews { closeOpened(); return }
        guard opened?.version != file.current else { return }
        let stamp = model.epoch
        do {
            let next = try await read()
            guard stamp == model.epoch, !model.concealed, !Task.isCancelled else { next.close(); return }
            if QLPreviewController.canPreview(next.url as NSURL) {
                let previous = opened
                opened = next
                previous?.close()
            } else {
                next.close()
                unavailable = true
            }
        } catch { if stamp == model.epoch, !Task.isCancelled { unavailable = true } }
    }

    private func read() async throws -> OpenedFile {
        #if DEBUG
        if model.uiTesting {
            let url = FileManager.default.temporaryDirectory.appending(path: "preview-\(file.id).txt")
            try Data("A preview of this file.".utf8).write(to: url)
            return OpenedFile(url: url, version: file.current, nonce: nil, engine: nil)
        }
        #endif
        guard let engine = model.engine else { throw CancellationError() }
        return try await OpenedFile.open(id: file.id, version: file.current, engine: engine)
    }
}

struct FileDetailView: View {
    let file: LibraryFile
    var historical = false
    /// Reached from the file's own preview, which already offers these.
    var previewed = false
    @Environment(SessionModel.self) private var model
    @State private var preview: SharedFile?
    @State private var fullscreenPreview: FullscreenPreviewLaunch?
    @State private var sharing: SharedFile?
    @State private var needsRestore = false
    @State private var confirmBackup = false
    @State private var confirmShare = false
    @State private var confirmEvict = false
    @State private var linking = false
    @State private var links: [FileLink] = []
    @State private var working = false
    @State private var failure: String?
    @State private var openedFile: OpenedFile?
    @State private var actionTask: Task<Void, Never>?
    @State private var visible = true
    @State private var nearbySending = false
    struct SharedFile: Identifiable { let url: URL; var id: URL { url } }
    private var available: Bool { file.canOpen && !needsRestore }
    private var backup: CloudBackup? { model.cloudBackups.first { $0.fileId == file.id && $0.versionId == file.current } }
    private var download: FileTransfers.Download? {
        guard let backup else { return nil }
        return model.fileTransfers.downloads.first { $0.id == backup.id && $0.stage != "done" }
    }

    var body: some View {
        List {
            FileSummaryRow(name: file.name, mime: file.mime, subtitle: fileSize(file.size) + " · " + (available ? file.statusLabel : String(localized: "Only in cloud")), expanded: true)
                .compactObjectRow().listRowBackground(Color.clear).accessibilityIdentifier("file.detail.title")
            if !previewed || (!model.localAccount && !available) {
                Section {
                    if !previewed {
                        SettingsAction("Preview file", systemImage: "doc.text.magnifyingglass", prominent: available) {
                            if PreviewFilterLogic.classify(mime: file.mime, name: file.name) != .unsupported {
                                openFullscreenPreview()
                            } else {
                                runAction { await open(share: false) }
                            }
                        }
                            .disabled(!available)
                    }
                    if !model.localAccount && !available {
                        SettingsAction("Restore to this device", glyph: .cloudDown, prominent: true) { runAction { await restore() } }
                            .disabled(download != nil).accessibilityIdentifier("file.restore")
                    }
                }.disabled(working)
            }
            Section("Share") {
                SettingsAction("Share nearby", systemImage: "wave.3.right") { nearbySending = true }.disabled(!available)
                if !model.localAccount { SettingsAction("Share by link", systemImage: "link") { linking = true }
                    .disabled(file.size > FileLinkTarget.maxBytes || !(available || file.backup != nil)).accessibilityIdentifier("file.link")
                if file.size > FileLinkTarget.maxBytes { Text("Files over 100 MiB cannot be shared by link.").font(.footnote).foregroundStyle(.secondary) }
                if !links.isEmpty {
                    NavigationLink { FileLinksView(scope: .file(file.id)) } label: { LabeledContent("Share links", value: links.count.formatted()) }
                        .accessibilityIdentifier("file.links")
                }
                }
                SettingsAction("Share to another app", systemImage: "square.and.arrow.up") { confirmShare = true }.disabled(!available)
                    .confirmationDialog("Share to another app", isPresented: $confirmShare, titleVisibility: .visible) {
                        Button("Share to another app") { runAction { await open(share: true) } }
                    } message: { Text("Shared copies leave dMsg's protection and cannot be recalled.") }
            }.disabled(working)
            Section {
                if !historical {
                    if file.backup?.verified == true {
                        Label("Backed up", systemImage: "checkmark.circle").foregroundStyle(.secondary)
                    } else if !model.localAccount {
                        SettingsAction("Back up to cloud", glyph: .cloudUp) { confirmBackup = true }
                            .disabled(!available)
                    }
                    NavigationLink("Manage file") { FileManagementView(file: file) }.accessibilityIdentifier("file.manage")
                    NavigationLink("File versions") { FileVersionsView(file: file) }.accessibilityIdentifier("file.versions")
                }
                if file.canOpen && file.backup?.verified == true {
                    SettingsAction("Remove local copy", systemImage: "internaldrive") { confirmEvict = true }.accessibilityIdentifier("file.evict")
                        .confirmationDialog("Remove local copy?", isPresented: $confirmEvict, titleVisibility: .visible) {
                            Button("Remove local copy", role: .destructive) { runAction { await evict() } }
                        } message: { Text("The verified cloud backup and file record are kept. Download this version again to open it on this device.") }
                }
            }.disabled(working)
            if working { ProgressView("Loading…") }
            if let failure { Text(failure).font(.footnote).foregroundStyle(.red).accessibilityIdentifier("files.action.failure") }
            if let download {
                Section("File transfers") {
                    FileTransferProgressView(id: download.id, stage: download.stage, bytes: download.bytes, total: download.totalBytes, failure: download.error, retry: download.retryAt)
                    NavigationLink("File transfers") { TransfersView() }
                }
            }
            Section("Details") {
                LabeledContent("Type", value: UTType(mimeType: file.mime)?.localizedDescription ?? file.mime)
                LabeledContent("Folder", value: (file.path ?? []).isEmpty ? String(localized: "Files") : (file.path ?? []).joined(separator: " / "))
                if let time = file.updatedAt ?? file.createdAt { LabeledContent("Modified") { Text(fileDate(time), format: .dateTime) } }
                if let backup = file.backup { LabeledContent("Backed up") { Text(fileDate(backup.backedUpAt), format: .dateTime) } }
                DisclosureGroup("Integrity") {
                    LabeledContent("Version", value: file.current).font(.footnote).textSelection(.enabled)
                    Text(file.sha256).font(.footnote.monospaced()).textSelection(.enabled)
                    CopyButton("Copy SHA-256", value: file.sha256)
                }
            }
        }.privateScreen().navigationTitle("File").navigationBarTitleDisplayMode(.inline)
            .fullScreenCover(item: $fullscreenPreview) { launch in FullscreenFilePreviewView(launch: launch) }
            .sheet(item: $preview) { file in VerifiedPreview(url: file.url) }
            .sheet(item: $sharing) { file in ShareSheet(items: [file.url]) }
            .sheet(isPresented: $confirmBackup) { NavigationStack { FileBackupView(files: [file]) } }
            .sheet(isPresented: $linking) { NavigationStack { FileLinkComposer(target: FileLinkTarget(file: file, remote: !available)) } }
            .sheet(isPresented: $nearbySending) { NavigationStack { NearbySendFilesSheet(files: [file]) } }
            .task(id: linking) { if !linking { await loadLinks() } }
            .onChange(of: file.canOpen) { _, value in if value { needsRestore = false } }
            .onChange(of: model.filesRevision) { _, _ in if file.canOpen { needsRestore = false } }
            .onChange(of: preview?.id) { before, after in if before != nil && after == nil { cleanup() } }
            .onChange(of: sharing?.id) { before, after in if before != nil && after == nil { cleanup() } }
            .onAppear { visible = true }
            .onDisappear { visible = false; if preview == nil && sharing == nil { actionTask?.cancel(); cleanup() } }
    }

    private func openFullscreenPreview() {
        if historical {
            let label = file.updatedAt.map { fileDate($0).formatted(date: .abbreviated, time: .shortened) }
            let item = FullscreenPreviewItem.fromLibrary(file, version: file.current, versionLabel: label)
            fullscreenPreview = FullscreenPreviewLaunch(items: [item], initialID: item.id, showFilter: false)
            return
        }
        let folder = file.folder ?? model.filesFolder
        let listing = model.filesListings[folder] ?? model.library
        let sorted = model.filesSort.files(listing.files)
        var items = sorted.map { FullscreenPreviewItem.fromLibrary($0) }
        if !items.contains(where: { $0.id == file.id }) {
            items = [FullscreenPreviewItem.fromLibrary(file)]
        }
        fullscreenPreview = FullscreenPreviewLaunch(items: items, initialID: file.id)
    }

    private func open(share: Bool) async {
        guard !working else { return }; model.activity()
        working = true; failure = nil; defer { working = false }; let stamp = model.epoch
        do {
            guard let engine = model.engine else { return }
            let opened = try await OpenedFile.open(id: file.id, version: file.current, engine: engine)
            guard stamp == model.epoch, !Task.isCancelled, !model.concealed, visible else {
                opened.close(); return
            }
            cleanup()
            openedFile = opened
            if share { sharing = SharedFile(url: opened.url) }
            else if QLPreviewController.canPreview(opened.url as NSURL) { preview = SharedFile(url: opened.url) }
            else { cleanup(); failure = String(localized: "Preview is unavailable for this file type. Share a copy to open it in another app.") }
        } catch {
            guard stamp == model.epoch, visible, !Task.isCancelled else { return }
            if let error = error as? MobileError, ["NOT_FOUND", "INTEGRITY_FAILED"].contains(error.fileCode ?? "") { needsRestore = true }
            cleanup(); failure = model.fileFailureMessage(error)
        }
    }

    private func loadLinks() async {
        let stamp = model.epoch
        guard let saved = try? await model.fileLinks(refresh: false), stamp == model.epoch, !Task.isCancelled else { return }
        links = saved.filter { $0.file == file.id }
    }

    private func restore() async {
        guard !working else { return }; let stamp = model.epoch
        working = true; failure = nil; defer { working = false }
        await model.loadCloudBackups(refresh: true)
        guard stamp == model.epoch, visible, !Task.isCancelled else { return }
        guard let backup else {
            failure = model.cloudBackupsFailed ? model.cloudBackupsError : String(localized: "No cloud backup is available for this version.")
            return
        }
        do { try await model.restoreCloudFile(backup, folder: file.folder ?? model.filesFolder) }
        catch { if stamp == model.epoch, visible, !Task.isCancelled { failure = model.fileFailureMessage(error) } }
    }

    private func evict() async {
        guard !working else { return }; let stamp = model.epoch
        working = true; failure = nil; defer { working = false }
        do {
            #if DEBUG
            if model.uiTesting { try model.evictFileFixture(file.id, version: file.current) }
            else { try await evictRemote() }
            #else
            try await evictRemote()
            #endif
            guard stamp == model.epoch, visible, !Task.isCancelled else { return }
            cleanup(); await model.loadFiles(); await model.loadCloudBackups(refresh: false)
        } catch { if stamp == model.epoch, visible, !Task.isCancelled { failure = model.fileFailureMessage(error) } }
    }

    private func evictRemote() async throws {
        guard let engine = model.engine else { throw CancellationError() }
        _ = try await coreOperation { try await engine.evictFile(id: file.id, version: file.current, operation: $0) }
    }

    private func runAction(_ work: @escaping @MainActor () async -> Void) {
        actionTask?.cancel()
        actionTask = Task { await work() }
    }

    private func cleanup() {
        openedFile?.close()
        openedFile = nil
    }
}

struct ShareSheet: UIViewControllerRepresentable {
    let items: [Any]
    func makeUIViewController(context: Context) -> UIActivityViewController { UIActivityViewController(activityItems: items, applicationActivities: nil) }
    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
