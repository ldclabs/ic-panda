import SwiftUI

struct FileTrashView: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var listing = LibraryListing.empty
    @State private var loading = true
    @State private var failure: String?
    @State private var restoring: Set<String> = []
    @State private var errors: [String: String] = [:]
    @State private var visible = true
    @State private var query = ""
    @State private var folderMeta: [String: FileSearchMeta] = [:]
    @State private var fileMeta: [String: FileSearchMeta] = [:]
    var body: some View {
        List {
            if let days = listing.trashDays {
                Section {
                    LabeledContent("Days before removal", value: days.formatted())
                    if !model.localAccount { Text("Cloud backups are kept. This only changes the copy on this device.").font(.footnote).foregroundStyle(.secondary) }
                }
            }
            if loading { ProgressView("Loading…") }
            if let failure { FileInlineFailure(message: failure, working: loading) { Task { await load() } } }
            ForEach(listing.folders) { folder in restoreRow(folder.id, name: folder.name, mime: "inode/directory", time: folder.trashedAt, spans: folderMeta[folder.id]?.nameSpans) }
            ForEach(listing.files) { file in restoreRow(file.id, name: file.name, mime: file.mime, time: file.trashedAt, spans: fileMeta[file.id]?.nameSpans) }
            if !loading && failure == nil && listing.files.isEmpty && listing.folders.isEmpty {
                if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    ContentUnavailableView("Trash is empty", systemImage: "trash")
                } else {
                    ContentUnavailableView.search(text: query)
                }
            }
        }.privateScreen().navigationTitle("Trash")
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search files")
            .task(id: query) {
                if !query.isEmpty { try? await Task.sleep(for: .milliseconds(160)) }
                if !Task.isCancelled { await load() }
            }.refreshable { await load() }
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Done") { dismiss() } } }
            .onAppear { visible = true }.onDisappear { visible = false }
    }

    private func restoreRow(_ id: String, name: String, mime: String, time: UInt64?, spans: [HighlightSpan]?) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            FileSummaryRow(name: name, mime: mime, subtitle: "", nameSpans: spans)
            if let time {
                LabeledContent("Deleted") { Text(fileDate(time), format: .dateTime) }.font(.footnote).foregroundStyle(.secondary)
                if let days = listing.trashDays {
                    LabeledContent("Removal date") { Text(fileDate(time).addingTimeInterval(Double(days) * 86_400), style: .date) }.font(.footnote).foregroundStyle(.secondary)
                }
            }
            if let error = errors[id] { Text(error).font(.footnote).foregroundStyle(.red) }
            Button("Restore") { Task { await restore(id) } }.buttonStyle(.bordered).disabled(restoring.contains(id))
                .accessibilityIdentifier("trash.restore.\(id)")
            if restoring.contains(id) { ProgressView() }
        }.padding(.vertical, 4)
    }

    private func restore(_ id: String) async {
        guard restoring.insert(id).inserted else { return }; let stamp = model.epoch
        errors[id] = nil; defer { restoring.remove(id) }
        do {
            try await model.restoreTrashItem(id)
            guard stamp == model.epoch, visible, !Task.isCancelled else { return }
            model.notice = String(localized: "Restored")
            await load(); await model.loadFiles()
        } catch { if stamp == model.epoch, visible, !Task.isCancelled { errors[id] = model.fileFailureMessage(error) } }
    }

    private func load() async {
        let stamp = model.epoch
        loading = true; failure = nil; defer { loading = false }
        do {
            let loaded = try await model.readTrashListing(query: query, fallbackTrashDays: listing.trashDays)
            guard stamp == model.epoch, visible, !Task.isCancelled else { return }
            listing = loaded.listing; folderMeta = loaded.folderMeta; fileMeta = loaded.fileMeta
        } catch { if stamp == model.epoch, visible, !Task.isCancelled { failure = model.fileFailureMessage(error) } }
    }
}
