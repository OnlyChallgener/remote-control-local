import Foundation

/// UTF-16 offsets match UITextInput positions. Delete a selection first, otherwise delete a
/// whole composed character on the requested side of the caret (never half a surrogate pair).
enum DraftDeletion {
    static func range(in text: String, start: Int, end: Int, forward: Bool) -> NSRange? {
        let utf16 = text as NSString
        let length = utf16.length
        guard length > 0 else { return nil }
        if (0...length).contains(start), (0...length).contains(end), start != end {
            return utf16.rangeOfComposedCharacterSequences(for: NSRange(location: min(start, end), length: abs(end - start)))
        }
        let caret = (0...length).contains(start) && start == end ? start : (forward ? 0 : length)
        let index = forward ? caret : caret - 1
        guard (0..<length).contains(index) else { return nil }
        return utf16.rangeOfComposedCharacterSequence(at: index)
    }
}
