import SwiftUI
import UIKit

final class ShareViewController: UIViewController, @MainActor UIDocumentInteractionControllerDelegate {
    private var handoff: UIDocumentInteractionController?

    private func openSelection(_ batch: String) throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: batch, directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                               attributes: [.protectionKey: FileProtectionType.complete])
        let url = directory.appending(path: String(localized: "Selected files") + ".dmsgselection")
        try Data(batch.utf8).write(to: url, options: [.atomic, .completeFileProtection])
        let document = UIDocumentInteractionController(url: url)
        document.uti = "net.dmsg.ios.share-selection"
        document.name = "dMsg"
        document.delegate = self
        handoff = document
        let anchor = CGRect(x: view.bounds.midX, y: view.safeAreaInsets.top, width: 1, height: 1)
        guard document.presentOpenInMenu(from: anchor, in: view, animated: true) else { throw CocoaError(.featureUnsupported) }
    }

    func documentInteractionController(_ controller: UIDocumentInteractionController, didEndSendingToApplication application: String?) {
        if application == "net.dmsg.ios" { extensionContext?.completeRequest(returningItems: nil) }
    }

    isolated deinit {
        if let directory = handoff?.url?.deletingLastPathComponent() { try? FileManager.default.removeItem(at: directory) }
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? []).flatMap { $0.attachments ?? [] }
        let sheet = ShareReview(attachments: providers.map(IncomingAttachment.init), cancel: { [weak self] in
            self?.extensionContext?.cancelRequest(withError: CocoaError(.userCancelled))
        }, open: { [weak self] batch in
            guard let self else { throw CancellationError() }
            try self.openSelection(batch)
        })
        let host = UIHostingController(rootView: sheet)
        addChild(host)
        host.view.frame = view.bounds
        host.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(host.view)
        host.didMove(toParent: self)
    }
}

private struct ShareReview: View {
    let attachments: [IncomingAttachment]
    let cancel: () -> Void
    let open: (String) throws -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var details: [Int: IncomingAttachment.Details] = [:]
    @State private var staged: [IncomingShare] = []
    private var saved: Int { staged.count }
    @State private var saving = false
    @State private var failed = false
    @State private var batch: String?
    private var valid: Bool { (1...10).contains(attachments.count) }
    @State private var prepared = false

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(attachments.indices, id: \.self) { index in
                        VStack(alignment: .leading, spacing: 8) {
                            let item = details[index]
                            if let image = item?.image {
                                Image(decorative: image, scale: 1).resizable().scaledToFit()
                                    .frame(maxWidth: .infinity, maxHeight: 180)
                            }
                            Label {
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(verbatim: item?.name ?? attachments[index].name)
                                    if let size = item?.size { Text(Int64(size), format: .byteCount(style: .file)).font(.subheadline).foregroundStyle(.secondary) }
                                }
                            } icon: {
                                Image(systemName: index < saved ? "checkmark.circle" : item?.image == nil ? "doc" : "photo")
                            }
                        }.accessibilityElement(children: .combine)
                    }
                } header: {
                    Text("Selected files")
                }
                if failed && prepared {
                    Label("The operation could not be completed. Please try again.", systemImage: "exclamationmark.circle")
                } else if failed || !valid {
                    Label("The selected items could not be staged. Open dMsg and try importing them there.", systemImage: "exclamationmark.circle")
                }
                if saving { ProgressView(value: Double(saved), total: Double(attachments.count)) }
            }
            .scrollContentBackground(.hidden).background(Color(uiColor: NativeTheme.paperGrouped))
            .navigationTitle("Shared with dMsg")
            .navigationBarTitleDisplayMode(typeSize.isAccessibilitySize ? .inline : .automatic)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        if !staged.isEmpty { try? IncomingShares().removeUnclaimed(staged) }
                        cancel()
                    }.disabled(saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(LocalizedStringKey(failed ? "Retry" : "Continue")) { Task { await save() } }
                        .disabled(saving || !valid)
                }
            }
        }
        .tint(Color(uiColor: NativeTheme.forest))
        .interactiveDismissDisabled(saving)
        .task {
            if valid && batch == nil { await save() }
        }
    }

    private func save() async {
        guard valid, !saving else { return }
        saving = true; failed = false
        defer { saving = false }
        do {
            let storage = try IncomingShares()
            let active = try batch ?? storage.beginBatch()
            batch = active
            while saved < attachments.count {
                try Task.checkCancellation()
                let index = saved
                let item = try await attachments[index].stage(in: storage, batch: active, position: index)
                staged.append(item)
                details[index] = await Task.detached {
                    (try? IncomingAttachment.fileDetails(storage.file(item), item.name))
                        ?? IncomingAttachment.Details(name: item.name, size: Int(item.size))
                }.value
            }
            try Task.checkCancellation()
            try storage.finishBatch(active)
            prepared = true
            try open(active)
        } catch is CancellationError {
            return
        } catch let error as CocoaError where error.code == .userCancelled {
            cancel()
        } catch { failed = true }
    }
}
