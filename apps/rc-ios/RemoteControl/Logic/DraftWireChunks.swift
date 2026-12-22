/// Plans a complete draft before any input reaches the host. The wire length is a UInt16
/// byte count, but a chunk boundary must never break a Swift Character.
enum DraftWireChunks {
    enum Segment: Equatable {
        case text(String)
        case key(Int)
    }

    static func splitRun(_ text: String, maxUTF8Bytes: Int = 65_535) -> [String]? {
        var chunks: [String] = []
        var start = text.startIndex
        var index = start
        var bytes = 0
        while index < text.endIndex {
            let next = text.index(after: index)
            let characterBytes = text[index..<next].utf8.count
            guard characterBytes <= maxUTF8Bytes else { return nil }
            if characterBytes > maxUTF8Bytes - bytes {
                chunks.append(String(text[start..<index]))
                start = index
                bytes = 0
            }
            bytes += characterBytes
            index = next
        }
        if start < text.endIndex { chunks.append(String(text[start...])) }
        return chunks
    }

    /// Newlines (including CRLF) and tabs are sent as keys rather than text.
    static func segments(_ text: String, maxUTF8Bytes: Int = 65_535) -> [Segment]? {
        var segments: [Segment] = []
        var start = text.startIndex
        for index in text.indices {
            let character = text[index]
            guard character.isNewline || character == "\t" else { continue }
            guard let chunks = splitRun(String(text[start..<index]), maxUTF8Bytes: maxUTF8Bytes) else { return nil }
            segments.append(contentsOf: chunks.map(Segment.text))
            segments.append(.key(character == "\t" ? Scan.tab : Scan.enter))
            start = text.index(after: index)
        }
        guard let chunks = splitRun(String(text[start...]), maxUTF8Bytes: maxUTF8Bytes) else { return nil }
        segments.append(contentsOf: chunks.map(Segment.text))
        return segments
    }
}
