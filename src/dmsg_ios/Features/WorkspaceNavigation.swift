import SwiftUI

extension View {
    /// The tab names the workspace. A mailbox can also name the folder being browsed.
    func workspaceRootTitle(visible: Bool = false) -> some View {
        navigationBarTitleDisplayMode(visible ? .large : .inline).toolbar(removing: visible ? nil : .title)
    }
}

/// Phones use a real stack: replacing a collapsed split-view detail during
/// its push transition can cancel the destination task and strand selection.
/// Both layouts share one selection, including programmatic favorite links.
struct WorkspaceNavigation<Sidebar: View, Detail: View>: View {
    @Environment(\.horizontalSizeClass) private var sizeClass
    @Binding var selection: String?
    var sidebarInitiallyVisible = false
    var showsRootTitle = false
    @State private var columnVisibility: NavigationSplitViewVisibility = .automatic
    @ViewBuilder var sidebar: (Binding<String?>?) -> Sidebar
    @ViewBuilder var detail: (String?) -> Detail

    var body: some View {
        if sizeClass == .compact {
            NavigationStack(path: Binding(
                get: { selection.map { [$0] } ?? [] },
                set: { selection = $0.last }
            )) {
                sidebar(nil)
                    .workspaceRootTitle(visible: showsRootTitle)
                    .navigationDestination(for: String.self) { detail($0) }
            }
        } else {
            NavigationSplitView(columnVisibility: $columnVisibility) {
                sidebar($selection).workspaceRootTitle(visible: showsRootTitle)
            } detail: {
                detail(selection).navigationBarTitleDisplayMode(.inline)
            }
            .navigationSplitViewStyle(.balanced)
            .onAppear { if sidebarInitiallyVisible && selection == nil { columnVisibility = .all } }
        }
    }
}
