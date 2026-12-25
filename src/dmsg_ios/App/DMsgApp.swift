import SwiftUI

@main
struct DMsgApp: App {
    @UIApplicationDelegateAdaptor(DMsgAppDelegate.self) private var appDelegate
    @State private var model = SessionModel()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            RootView().environment(model).tint(Theme.forest)
                #if DEBUG
                .preferredColorScheme(model.uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-dark") ? .dark : nil)
                .background { if model.storePreview { PreviewTouchInstaller() } }
                #endif
                .task { await model.start() }
                .onOpenURL { url in
                    if url.isFileURL {
                        Task { await model.receiveSharedDocument(url) }
                        return
                    }
                    if model.localAccount, url.host != "open" { return }
                    if let invitation = ChannelInvitationLink(url) { ChannelNavigation.shared.pending = invitation }
                    if let link = ConnectLink(url) { ConnectNavigation.shared.pending = link }
                    if url.scheme == "dmsg", url.host == "open", let destination = WorkspaceDestination(rawValue: url.lastPathComponent), url.query == nil, url.fragment == nil { IntentNavigation.shared.destination = destination }
                }
                .task(id: "push:\(model.session?.account ?? ""):\(model.session?.generation ?? 0)") {
                    if model.cloudAccount, model.unlocked { await model.push.refresh(model) }
                }
                .onReceive(NotificationCenter.default.publisher(for: .dmsgPushToken)) { _ in Task { if model.cloudAccount { await model.push.refresh(model) } } }
                .onReceive(NotificationCenter.default.publisher(for: .dmsgPushRegistrationFailed)) { _ in model.push.registrationFailed() }
                .onReceive(NotificationCenter.default.publisher(for: .dmsgPushOpen)) { _ in
                    Task { await model.openPendingPushRoute() }
                }
                .onChange(of: model.localAccount) { _, local in
                    if !local { Task { await model.openPendingPushRoute() } }
                }
                .onReceive(NotificationCenter.default.publisher(for: .dmsgPushReceived)) { received in
                    if let group = received.object as? String { model.notifications.withhold(group) }
                    Task { await model.notifications.refresh(model, receive: true) }
                }
                .task(id: "notifications:\(scenePhase == .active):\(model.concealed):\(model.session != nil):\(model.session?.generation ?? 0)") {
                    guard !model.localAccount, !model.concealed, model.session != nil, scenePhase == .active else { return }
                    while !Task.isCancelled {
                        await model.notifications.refresh(model, receive: true)
                        do { try await Task.sleep(for: .seconds(model.pollSeconds(60))) } catch { break }
                    }
                }
                .onChange(of: model.contentRevision) { _, _ in Task { await model.notifications.refresh(model) } }
                .onChange(of: model.epoch) { _, _ in
                    model.notifications.clearVisibility()
                    Task { await model.openPendingPushRoute() }
                }
                .task(id: model.session != nil && !model.localAccount) {
                    if model.session != nil, !model.localAccount { await model.purchases.listen(model) }
                }
                .task(id: "store:\(model.concealed):\(model.epoch):\(model.unlocked)") {
                    if model.cloudAccount, !model.concealed, model.unlocked, !model.purchases.working { await model.purchases.refresh(model) }
                }
                .task(id: "\(scenePhase == .active):\(model.session?.account ?? ""):\(model.session?.generation ?? 0)") {
                    guard model.cloudAccount, scenePhase == .active, model.session?.account != nil else { return }
                    while !Task.isCancelled {
                        await model.refreshRecoveryWarning()
                        do { try await Task.sleep(for: .seconds(model.pollSeconds(60))) } catch { break }
                    }
                }
                // Only leaving the foreground ends the driver, not a passing control center.
                .task(id: "content-sync:\(scenePhase != .background):\(model.session?.generation ?? 0):\(model.unlocked):\(model.automaticSyncEnabled)") {
                    guard model.cloudAccount, scenePhase != .background, model.unlocked else { return }
                    await model.watchContentSync()
                }
                .task(id: "autofill:\(scenePhase == .active):\(model.epoch):\(model.unlocked):\(model.concealed):\(model.autoFillRevision)") {
                    guard scenePhase == .active, model.unlocked, !model.concealed else { return }
                    while !Task.isCancelled {
                        await model.refreshAutoFill().value
                        do { try await Task.sleep(for: .seconds(300)) } catch { return }
                    }
                }
                .task(id: "hints:\(scenePhase == .active):\(model.session?.generation ?? 0):\(model.unlocked)") {
                    guard model.cloudAccount, scenePhase == .active, model.unlocked else { return }
                    await model.watchHints()
                }
                .task(id: "network:\(scenePhase == .active):\(model.unlocked)") {
                    guard model.cloudAccount, scenePhase == .active, model.unlocked else { return }
                    await model.watchNetwork()
                }
                .task(id: "file-transfers:\(scenePhase == .active):\(model.session?.generation ?? 0):\(model.unlocked)") {
                    guard model.cloudAccount, scenePhase == .active, model.unlocked else { return }
                    await model.fileTransfers.watch(model)
                }
                .task(id: "maintenance:\(scenePhase == .active):\(model.concealed):\(model.session?.generation ?? 0)") {
                    guard scenePhase == .active, !model.concealed, model.unlocked else { return }
                    while !Task.isCancelled {
                        await model.maintenancePass()
                        do { try await Task.sleep(for: .seconds(model.pollSeconds(60))) } catch { break }
                    }
                }
                .task(id: "app-update:\(scenePhase == .active):\(model.unlocked):\(model.concealed):\(model.cloudAccount)") {
                    guard scenePhase == .active, model.unlocked, !model.concealed, model.cloudAccount else { return }
                    model.checkAppUpdateIfDue()
                }
                .onChange(of: scenePhase) { _, phase in
                    if phase != .active { model.notifications.clearVisibility() }
                    switch phase {
                    case .inactive: model.inactive()
                    case .background: model.background()
                    case .active: Task { await model.foreground() }
                    @unknown default: model.inactive()
                    }
                }
                .onReceive(NotificationCenter.default.publisher(for: UIApplication.protectedDataWillBecomeUnavailableNotification)) { _ in
                    model.protectedDataUnavailable()
                }
                .onReceive(Timer.publish(every: 30, on: .main, in: .common).autoconnect()) { _ in
                    Task { await model.idleTick() }
                }
        }
    }
}
