import QuickLook
import SwiftUI

struct IncomingSharesView: View {
    var showsDone = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(SessionModel.self) private var model
    @State private var entries: [IncomingShare] = []
    @State private var destination: (id: String, name: String)?
    @State private var choosingFolder = false
    @State private var choosingAccount = false
    @State private var importing: IncomingShare?
    @State private var nearby: IncomingShare?
    @State private var discarding: IncomingShare?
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
                ForEach(entries) { entry in
                    Section {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(verbatim: entry.name).font(.body.weight(.semibold))
                            Text(entry.size, format: .byteCount(style: .file)).rowSubtitle()
                        }
                        if entry.sha256.isEmpty {
                            Text("The source copy was interrupted. Discard it and select the source again.")
                        } else if entry.accountHash == nil || entry.accountHash == IncomingShares.accountHash(account) {
                            if let original = entry.folder { LabeledContent("Destination folder", value: folderName(original)) }
                            Button("Preview file", systemImage: "eye") { Task { await openPreview(entry) } }
                                .accessibilityIdentifier("incoming.preview.\(entry.id)")
                            Button("Import into this account", systemImage: "square.and.arrow.down") { importing = entry }
                                .accessibilityIdentifier("incoming.import.\(entry.id)")
                            Button("Share nearby", systemImage: "dot.radiowaves.left.and.right") { nearby = entry }
                                .accessibilityIdentifier("incoming.nearby.\(entry.id)")
                        } else {
                            Text("Continue this import in the account you originally selected.")
                        }
                        Button(role: .destructive) { discarding = entry } label: {
                            Label("Discard staged copy", systemImage: "trash").foregroundStyle(.red)
                        }
                            .accessibilityIdentifier("incoming.discard.\(entry.id)")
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
            .sheet(item: $nearby) { entry in NavigationStack { NearbySendFilesSheet(staged: entry) } }
            .onChange(of: model.concealed) { _, concealed in if concealed { preview = nil } }
            .confirmationDialog("Import into this account", isPresented: Binding(get: { importing != nil }, set: { if !$0 { importing = nil } }),
                                titleVisibility: .visible, presenting: importing) { entry in
                Button("Import") { Task { await receive(entry) } }
            } message: { entry in
                Text(verbatim: [entry.name, model.session?.account, folderName(entry.folder ?? folder)].compactMap { $0 }.joined(separator: "\n"))
            }
            .confirmationDialog("Discard this staged copy?", isPresented: Binding(get: { discarding != nil }, set: { if !$0 { discarding = nil } }),
                                titleVisibility: .visible, presenting: discarding) { entry in
                Button("Discard", role: .destructive) { Task {
                    do { try IncomingShares().remove(entry); await load(); await model.loadFileSummary() } catch { model.reportFileError(error) }
                } }
            }
    }

    private func load() async {
        let stamp = model.epoch
        do {
            let items = try await Task.detached { try IncomingShares().list() }.value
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

    private func receive(_ entry: IncomingShare) async {
        guard model.unlocked, !model.concealed, let account = model.session?.account, let paths = model.files, let engine = model.engine, !working else { return }
        let stamp = model.epoch, selectedFolder = folder
        working = true; defer { working = false }
        do {
            let storage = try IncomingShares()
            let record = try await Task.detached {
                try paths.prepareSharedImport(entry, from: storage, account: account, folder: selectedFolder)
            }.value
            guard stamp == model.epoch, !model.concealed else { return }
            _ = try await model.transfer.run(entry.name) {
                try await engine.importFile(name: record.handle, folder: record.folder, sharedId: entry.id, operation: $0)
            }
            try paths.finishImport(paths.staging.appending(path: record.handle))
            try storage.remove(entry)
            guard stamp == model.epoch else { return }
            model.revealLocalFileListing(in: record.folder)
            model.notice = model.fileImportNotice
            await load(); await model.loadFiles()
        } catch { if stamp == model.epoch { await load(); model.reportFileError(error) } }
    }
}
