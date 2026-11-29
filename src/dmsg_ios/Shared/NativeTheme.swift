import UIKit

/// The palette lives in `Shared/Palette.xcassets`, which the app and every
/// extension compile into their own bundles. Radii are the only shape tokens.
enum NativeTheme {
    static let forest = UIColor(named: "Forest")!
    static let paper = UIColor(named: "Paper")!
    static let paperGrouped = UIColor(named: "PaperGrouped")!

    /// Thumbnails, quotes and small avatars.
    static let radiusSmall: CGFloat = 8
    /// Cards, fields and notices.
    static let radius: CGFloat = 12
    /// Message bubbles and feature cards.
    static let radiusLarge: CGFloat = 18
    /// 44 pt fields: round on one line, a rounded box when they grow.
    static let radiusField: CGFloat = 22
}
