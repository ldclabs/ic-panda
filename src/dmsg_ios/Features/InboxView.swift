import Foundation

struct InboxLetter: Decodable, Identifiable, Equatable {
    let orderId: String
    let sender: String
    let state: String
    let text: String
    let createdAt: UInt64
    var read: Bool
    var archived: Bool
    let abortReason: String?
    var id: String { orderId }
}
