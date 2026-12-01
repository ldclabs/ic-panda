import AVFoundation
import SwiftUI
import VisionKit

/// The scan button owns presentation. Opening a form that contains it never requests camera access.
struct QRCodeScanButton: View {
    private let title: LocalizedStringKey
    private let prominent: Bool
    private let receive: (String) -> Void
    @State private var scanning = false

    init(_ title: LocalizedStringKey = "Scan QR code", prominent: Bool = false, receive: @escaping (String) -> Void) {
        self.title = title
        self.prominent = prominent
        self.receive = receive
    }

    var body: some View {
        if QRCodeScanner.simulated || DataScannerViewController.isSupported {
            Group {
                if prominent {
                    SettingsAction(title, systemImage: "qrcode.viewfinder", prominent: true) { scanning = true }
                } else {
                    Button(title, systemImage: "qrcode.viewfinder") { scanning = true }
                }
            }
            .accessibilityIdentifier("qr.scan")
            .sheet(isPresented: $scanning) { QRCodeScanner(receive: receive) }
        }
    }
}

private struct QRCodeScanner: View {
    let receive: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL
    private enum Phase { case requesting, scanning, denied, unavailable, finished }
    @State private var state = Phase.requesting

    static var simulated: Bool {
        #if DEBUG && targetEnvironment(simulator)
        let arguments = ProcessInfo.processInfo.arguments
        return arguments.contains("--ui-testing") && arguments.contains("--ui-qr-scanner")
        #else
        return false
        #endif
    }

    var body: some View {
        NavigationStack {
            Group {
                switch state {
                case .requesting: ProgressView()
                case .scanning:
                    VStack(spacing: 0) {
                        GeometryReader { geometry in viewfinder(size: geometry.size) }
                        Text("Place the QR code inside the frame.")
                            .font(.body).multilineTextAlignment(.center)
                            .padding().frame(maxWidth: .infinity)
                            .accessibilityIdentifier("qr.guidance")
                    }
                case .denied, .unavailable:
                    ContentUnavailableView {
                        Label("Camera unavailable", systemImage: "camera")
                    } actions: {
                        if state == .denied, let url = URL(string: UIApplication.openSettingsURLString) {
                            Button("Open Settings") { openURL(url) }
                        }
                    }
                case .finished: Color.clear
                }
            }
            .privateScreen()
            .navigationTitle("Scan QR code").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { finish() }.accessibilityIdentifier("qr.cancel")
                }
            }
        }
        .task {
            if Self.simulated {
                state = ProcessInfo.processInfo.arguments.contains("--ui-camera-denied") ? .denied : .scanning
                return
            }
            let allowed = await AVCaptureDevice.requestAccess(for: .video)
            guard !Task.isCancelled, state == .requesting else { return }
            if allowed && DataScannerViewController.isAvailable { state = .scanning }
            else { cameraUnavailable() }
        }
        .onChange(of: scenePhase) { _, phase in if phase == .background { finish() } }
    }

    private func viewfinder(size: CGSize) -> some View {
        let side = min(360, min(size.width, size.height) * 0.76)
        let frame = CGRect(x: (size.width - side) / 2, y: (size.height - side) / 2, width: side, height: side)
        let window = Path(roundedRect: frame, cornerRadius: Theme.radius)
        return ZStack {
            if Self.simulated {
                Color.gray
            } else if side > 0 {
                LiveQRScanner(region: frame, receive: { text in
                    guard state == .scanning else { return }
                    finish()
                    receive(text)
                }, unavailable: cameraUnavailable)
            }
            ZStack {
                Path { path in
                    path.addRect(CGRect(origin: .zero, size: size))
                    path.addPath(window)
                }.fill(.black.opacity(0.5), style: FillStyle(eoFill: true))
                window.stroke(.black.opacity(0.6), lineWidth: 5)
                window.stroke(.white, lineWidth: 3)
            }.allowsHitTesting(false).accessibilityHidden(true)
        }
        .frame(width: size.width, height: size.height)
        .clipped()
    }

    private func cameraUnavailable() {
        guard state != .finished else { return }
        state = AVCaptureDevice.authorizationStatus(for: .video) == .denied ? .denied : .unavailable
    }

    private func finish() {
        state = .finished
        dismiss()
    }
}

private struct LiveQRScanner: UIViewControllerRepresentable {
    let region: CGRect
    let receive: (String) -> Void
    let unavailable: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(receive: receive, unavailable: unavailable) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let controller = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .accurate, recognizesMultipleItems: false, isHighFrameRateTrackingEnabled: false,
            isPinchToZoomEnabled: true, isGuidanceEnabled: false, isHighlightingEnabled: true)
        controller.delegate = context.coordinator
        controller.regionOfInterest = region
        do { try controller.startScanning() }
        catch { Task { @MainActor in unavailable() } }
        return controller
    }

    func updateUIViewController(_ controller: DataScannerViewController, context: Context) {
        if controller.regionOfInterest != region { controller.regionOfInterest = region }
    }

    static func dismantleUIViewController(_ controller: DataScannerViewController, coordinator: Coordinator) {
        controller.delegate = nil
        controller.stopScanning()
    }

    @MainActor final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let receive: (String) -> Void
        let unavailable: () -> Void
        private var received = false

        init(receive: @escaping (String) -> Void, unavailable: @escaping () -> Void) {
            self.receive = receive
            self.unavailable = unavailable
        }

        func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
            guard !received else { return }
            for item in addedItems {
                if case .barcode(let code) = item, let text = code.payloadStringValue, text.utf8.count <= 4096 {
                    received = true
                    dataScanner.stopScanning()
                    receive(text)
                    return
                }
            }
        }

        func dataScanner(_ dataScanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
            unavailable()
        }
    }
}
