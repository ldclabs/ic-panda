import SwiftUI
import UIKit

final class ShareViewController: UIViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        let providers = (extensionContext?.inputItems as? [NSExtensionItem] ?? []).flatMap { $0.attachments ?? [] }
        let sheet = ShareReview(attachments: providers.map(IncomingAttachment.init), cancel: { [weak self] in
            self?.extensionContext?.cancelRequest(withError: CocoaError(.userCancelled))
        }, done: { [weak self] in
            self?.extensionContext?.completeRequest(returningItems: nil)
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
    let done: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var details: [Int: IncomingAttachment.Details] = [:]
    @State private var saved = 0
    @State private var saving = false
    @State private var failed = false
    private var valid: Bool { (1...10).contains(attachments.count) }
    private var complete: Bool { valid && saved == attachments.count }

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
                } footer: {
                    VStack(alignment: .leading, spacing: 4) {
                        if complete { Text("Saved on this device") }
                        Text("Open and unlock dMsg to import these items or share them nearby.")
                    }
                }
                if failed || !valid {
                    Label("The selected items could not be staged. Open dMsg and try importing them there.", systemImage: "exclamationmark.circle")
                }
                if saving { ProgressView(value: Double(saved), total: Double(attachments.count)) }
            }
            .scrollContentBackground(.hidden).background(Color(uiColor: NativeTheme.paperGrouped))
            .navigationTitle("Shared with dMsg")
            .navigationBarTitleDisplayMode(typeSize.isAccessibilitySize ? .inline : .automatic)
            .toolbar {
                if !complete {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel", action: cancel).disabled(saving) }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if complete { Button("Done", action: done) }
                    else { Button(LocalizedStringKey(failed ? "Retry" : "Save to dMsg")) { Task { await save() } }.disabled(saving || !valid) }
                }
            }
        }
        .tint(Color(uiColor: NativeTheme.forest))
        .interactiveDismissDisabled(saving)
        .task {
            guard valid else { return }
            for index in attachments.indices {
                let detail = await attachments[index].details()
                guard !Task.isCancelled else { return }
                details[index] = detail
            }
        }
    }

    private func save() async {
        guard valid, !saving, !complete else { return }
        saving = true; failed = false
        defer { saving = false }
        do {
            let storage = try IncomingShares()
            while saved < attachments.count {
                try await attachments[saved].stage(in: storage)
                saved += 1
            }
        } catch { failed = true }
    }
}
