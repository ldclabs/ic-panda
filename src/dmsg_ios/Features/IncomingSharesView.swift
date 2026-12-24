import QuickLook
import SwiftUI

private struct IncomingBatch: Identifiable {
    let id: String
    let files: [IncomingShare]
}

struct IncomingSharesView: View {
    var showsDone = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(SessionModel.self) private var model
    @State private var entries: [IncomingShare] = []
    @State private var destination: (id: String, name: String)?
    @State private var choosingFolder = false
    @State private var choosingAccount = false
    @State private var importing: IncomingBatch?
    @State private var nearby: IncomingBatch?
    @State private var discarding: IncomingBatch?
    @State private var preview: FileDetailView.SharedFile?
    @State private var working = false
    @State private var failed = false
    @State private var loaded = false

    private var folder: String { destination?.id ?? model.filesFolder }

    private func folderName(_ id: String) -> String {
        if id == "root" { return String(localized: "Files") }
        if let destination, destination.id == id { return destination.name }
        return model.filesListings[id]?.folder?.name ?? id
    }

    private var batches: [IncomingBatch] {
        let groups = Dictionary(grouping: entries, by: \.reviewGroup)
        return groups.map { id, files in
            IncomingBatch(id: id, files: files.sorted { ($0.position ?? 0, $0.id) < ($1.position ?? 0, $1.id) })
        }.sorted { $0.id < $1.id }
    }

    var body: some View {
        List {
            if !entries.isEmpty, let account = model.session?.account {
                Section {
                    LabeledContent("Current account") {
                        VStack(alignment: .trailing) {
                            if model.localAccount { Text("Local account") }
                            else if let name = model.accountIdentities[account]?.name { Text(name) }
                            Text(verbatim: account).font(.footnote.monospaced()).textSelection(.enabled)
                                .environment(\.layoutDirection, .leftToRight)
                        }
                    }
                } footer: {
                    Text("Shared items are waiting on this device. Importing encrypts them into the currently selected account.")
                }
                Section {
                    Button { choosingFolder = true } label: {
                        LabeledContent { Text(verbatim: folderName(folder)) } label: { Label("Destination folder", glyph: .folder) }
                    }.accessibilityIdentifier("incoming.folder")
                    Button("Switch account", glyph: .account) { choosingAccount = true }
                        .accessibilityIdentifier("incoming.account")
                }.disabled(working)
                ForEach(batches) { batch in
                    let owner = IncomingShares.accountHash(account)
                    let available = batch.files.allSatisfy { !$0.sha256.isEmpty && ($0.accountHash == nil || $0.accountHash == owner) }
                    Section {
                        LabeledContent("Selected files", value: batch.files.count.formatted())
                        ForEach(batch.files) { entry in
                            let readable = !entry.sha256.isEmpty && (entry.accountHash == nil || entry.accountHash == owner)
                            Button { Task { await openPreview(entry) } } label: {
                                LabeledContent {
                                    Text(entry.size, format: .byteCount(style: .file)).rowSubtitle()
                                } label: { Text(verbatim: entry.name) }
                            }.disabled(!readable)
                                .accessibilityHint(Text("Preview file"))
                                .accessibilityIdentifier("incoming.preview.\(entry.id)")
                            if readable, let original = entry.folder { LabeledContent("Destination folder", value: folderName(original)) }
                        }
                        if available {
                            Button("Import into this account", systemImage: "square.and.arrow.down") { importing = batch }
                                .accessibilityIdentifier("incoming.import.\(batch.id)")
                                .confirmationDialog("Import into this account", isPresented: $importing.holds(\.id, batch.id), titleVisibility: .visible) {
                                    Button("Import") { Task { await receive(batch) } }
                                } message: {
                                    let destinations = batch.files.map { folderName($0.folder ?? folder) }
                                    Text(verbatim: (batch.files.map(\.name) + [model.session?.account].compactMap { $0 } + Set(destinations).sorted()).joined(separator: "\n"))
                                }
                            Button("Share nearby", systemImage: "dot.radiowaves.left.and.right") { nearby = batch }
                                .accessibilityIdentifier("incoming.nearby.\(batch.id)")
                        } else if batch.files.contains(where: { $0.sha256.isEmpty }) {
                            Text("The source copy was interrupted. Discard it and select the source again.")
                        } else {
                            Text("Continue this import in the account you originally selected.")
                        }
                        Button(role: .destructive) { discarding = batch } label: {
                            Label("Discard staged copy", systemImage: "trash").foregroundStyle(.red)
                        }.accessibilityIdentifier("incoming.discard.\(batch.id)")
                            .confirmationDialog("Discard staged copy", isPresented: $discarding.holds(\.id, batch.id), titleVisibility: .visible) {
                                Button("Discard", role: .destructive) { Task {
                                    do { let storage = try IncomingShares(); for entry in batch.files { try storage.remove(entry) }; await load(); await model.loadFileSummary() } catch { model.reportFileError(error) }
                                } }
                            } message: {
                                Text(verbatim: batch.files.map(\.name).joined(separator: "\n"))
                            }
                    }.disabled(working)
                }
            }
            if working {
                if model.transfer.running { TransferStatusView() }
                else { ProgressView("Loading…") }
            }
            if failed {
                FileInlineFailure(message: String(localized: "Shared items are unavailable. Open the app again after unlocking this device."), working: false) { Task { await load() } }
            } else if entries.isEmpty {
                if loaded { ContentUnavailableView("No shared items waiting", systemImage: "tray") }
                else { ProgressView("Loading…") }
            }
        }.privateScreen().navigationTitle("Shared with dMsg")
            .navigationBarTitleDisplayMode(typeSize.isAccessibilitySize ? .inline : .automatic)
            .task(id: model.incomingSharesArrived) { await load() }.refreshable { await load() }
            .toolbar { if showsDone { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() }.disabled(working) } } }
            .interactiveDismissDisabled(working)
            .sheet(isPresented: $choosingFolder) { NavigationStack {
                FileFolderPicker { id, name in destination = (id, name) }
            } }
            .sheet(isPresented: $choosingAccount) { NavigationStack {
                AccountsView {
                    choosingAccount = false
                    if !model.unlocked { IntentNavigation.shared.destination = .imports }
                }.toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { choosingAccount = false } } }
            } }
            .onChange(of: model.showingJoinAccount) { _, joining in if joining { choosingAccount = false } }
            .sheet(item: $preview) { file in
                if model.unlocked && !model.concealed { VerifiedPreview(url: file.url) }
            }
            .sheet(item: $nearby, onDismiss: { Task { await load() } }) { batch in NavigationStack { NearbySendFilesSheet(staged: batch.files) } }
            .onChange(of: model.concealed) { _, concealed in if concealed { preview = nil } }
    }

    private func load() async {
        let stamp = model.epoch
        do {
            let currentOnly = showsDone
            let items = try await Task.detached {
                let storage = try IncomingShares()
                return try currentOnly ? storage.selection() : storage.list()
            }.value
            guard stamp == model.epoch, !Task.isCancelled else { return }
            entries = items; failed = false; loaded = true
        } catch { if stamp == model.epoch, !Task.isCancelled { failed = true; loaded = true } }
    }

    private func openPreview(_ entry: IncomingShare) async {
        guard !working, model.unlocked, !model.concealed, let account = model.session?.account,
              entry.accountHash == nil || entry.accountHash == IncomingShares.accountHash(account) else { return }
        let stamp = model.epoch
        working = true; defer { working = false }
        do {
            let url = try await Task.detached {
                let storage = try IncomingShares()
                let url = try storage.file(storage.readable(entry, account: account))
                guard try IncomingShares.digest(url) == entry.sha256 else { throw CocoaError(.fileReadCorruptFile) }
                return url
            }.value
            guard stamp == model.epoch, !model.concealed else { return }
            if QLPreviewController.canPreview(url as NSURL) { preview = .init(url: url) }
            else { model.error = String(localized: "Could not decode this file for preview.") }
        } catch { if stamp == model.epoch { model.reportFileError(error) } }
    }

    private func receive(_ batch: IncomingBatch) async {
        guard model.unlocked, !model.concealed, let account = model.session?.account, let paths = model.files, let engine = model.engine, !working else { return }
        let stamp = model.epoch, selectedFolder = folder
        working = true; defer { working = false }
        do {
            let storage = try IncomingShares()
            for entry in batch.files {
                guard stamp == model.epoch, model.unlocked, !model.concealed else { return }
                let record = try await Task.detached {
                    try paths.prepareSharedImport(entry, from: storage, account: account, folder: selectedFolder)
                }.value
                guard stamp == model.epoch, !model.concealed else { return }
                _ = try await model.transfer.run(entry.name) {
                    try await engine.importFile(name: record.handle, folder: record.folder, sharedId: entry.id, operation: $0)
                }
                try paths.finishImport(paths.staging.appending(path: record.handle))
                try storage.remove(entry)
                guard stamp == model.epoch, !model.concealed else { return }
                model.revealLocalFileListing(in: record.folder)
            }
            model.notice = model.fileImportNotice
            await load(); await model.loadFiles()
        } catch {
            guard stamp == model.epoch else { return }
            await load()
            await model.loadFiles()
            if stamp == model.epoch { model.reportFileError(error) }
        }
    }
}
