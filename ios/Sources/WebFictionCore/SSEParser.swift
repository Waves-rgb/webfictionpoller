import Foundation

/// One dispatched Server-Sent Event frame.
public struct SSEFrame: Sendable, Equatable {
    public let id: String?
    public let event: String
    public let data: String

    public init(id: String?, event: String, data: String) {
        self.id = id
        self.event = event
        self.data = data
    }
}

/// Incremental SSE line parser (RFC 8895 / HTML living standard).
/// Handles `\r\n` and `\n`, comment lines (`:`), multi-line `data:` fields,
/// and blank-line event dispatch.
public struct SSEParser: Sendable {
    private var currentID: String?
    private var currentEvent: String = "message"
    private var dataLines: [String] = []
    private var hasFields = false

    public init() {}

    /// Feeds one line (without trailing newline) and returns a completed frame
    /// when a blank line dispatches an event with data.
    public mutating func feed(line rawLine: String) -> SSEFrame? {
        let line = rawLine.hasSuffix("\r") ? String(rawLine.dropLast()) : rawLine
        if line.isEmpty {
            return flush()
        }
        if line.hasPrefix(":") {
            // Heartbeat / comment.
            return nil
        }
        let field: String
        let value: String
        if let colon = line.firstIndex(of: ":") {
            field = String(line[..<colon])
            var rest = line[line.index(after: colon)...]
            if rest.first == " " { rest = rest.dropFirst() }
            value = String(rest)
        } else {
            field = line
            value = ""
        }
        switch field {
        case "event":
            currentEvent = value
            hasFields = true
        case "data":
            dataLines.append(value)
            hasFields = true
        case "id":
            if !value.contains("\0") {
                currentID = value
            }
            hasFields = true
        default:
            break
        }
        return nil
    }

    /// Dispatches any buffered frame at stream end or blank line.
    public mutating func flush() -> SSEFrame? {
        defer {
            currentEvent = "message"
            dataLines.removeAll(keepingCapacity: true)
            hasFields = false
        }
        guard hasFields, !dataLines.isEmpty else { return nil }
        return SSEFrame(
            id: currentID,
            event: currentEvent.isEmpty ? "message" : currentEvent,
            data: dataLines.joined(separator: "\n")
        )
    }
}
