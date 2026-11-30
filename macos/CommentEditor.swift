import AppKit

/// The comment box of the comment and reply dialogs: an editor with mention
/// suggestions and a hint below it.
final class CommentComposer: NSView {
    let editor: CommentEditor
    private static let width: CGFloat = 380
    private static let editorHeight: CGFloat = 150

    init(text: String, people: [String], hint: String) {
        editor = CommentEditor(frame: NSRect(x: 0, y: 0, width: Self.width, height: Self.editorHeight))
        super.init(frame: NSRect(x: 0, y: 0, width: Self.width, height: Self.editorHeight + 24))
        editor.people = people
        editor.string = text
        editor.setSelectedRange(NSRange(location: (text as NSString).length, length: 0))

        let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: Self.width, height: Self.editorHeight))
        scroll.documentView = editor
        scroll.hasVerticalScroller = true
        scroll.borderType = .bezelBorder
        addSubview(scroll)

        let label = NSTextField(labelWithString: hint)
        label.font = .systemFont(ofSize: 11)
        label.textColor = .secondaryLabelColor
        label.lineBreakMode = .byTruncatingTail
        label.frame = NSRect(x: 0, y: Self.editorHeight + 6, width: Self.width, height: 16)
        addSubview(label)

        // Added last so the list floats above the editor and the hint.
        addSubview(editor.suggestions)
    }

    required init?(coder: NSCoder) { nil }

    override var isFlipped: Bool { true }
}

/// A plain-text editor that suggests people to mention after "@".
///
/// The list narrows as you type and never changes the text by itself. Return, Tab,
/// or a click inserts "@Name " for the selected person. Up and Down move the
/// selection, and Escape closes the list until the next "@".
final class CommentEditor: NSTextView, NSTableViewDataSource, NSTableViewDelegate {
    var people: [String] = []
    /// Floating list of matching people. The composer adds it to its view.
    let suggestions = NSScrollView()
    private var matches: [String] = []
    private let list = NSTableView()
    /// Location of an "@" whose suggestions were closed with Escape.
    private var dismissed: Int?
    /// Set when someone picks a row with Up or Down. Narrowing the list then keeps
    /// that person selected instead of the best match.
    private var pickedWithArrows = false
    private static let cell = NSUserInterfaceItemIdentifier("person")
    private static let visibleRows = 5

    private var suggestionsVisible: Bool { !suggestions.isHidden }
    private var selectedSuggestion: String? {
        matches.indices.contains(list.selectedRow) ? matches[list.selectedRow] : nil
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        isRichText = false
        allowsUndo = true
        font = .systemFont(ofSize: 13)
        // Grow downward inside a scroll view and wrap at its width.
        minSize = NSSize(width: 0, height: frame.height)
        maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: .greatestFiniteMagnitude)
        isVerticallyResizable = true
        autoresizingMask = [.width]
        textContainer?.containerSize = NSSize(width: frame.width, height: .greatestFiniteMagnitude)
        textContainer?.widthTracksTextView = true
        setAccessibilityLabel("Comment")

        list.addTableColumn(NSTableColumn(identifier: Self.cell))
        list.headerView = nil
        list.style = .plain
        list.rowHeight = 20
        list.dataSource = self
        list.delegate = self
        list.target = self
        list.action = #selector(choose(_:))
        // Keep typing in the editor while the list is open.
        list.refusesFirstResponder = true
        list.setAccessibilityLabel("People to mention")
        suggestions.documentView = list
        suggestions.hasVerticalScroller = true
        suggestions.borderType = .lineBorder
        suggestions.isHidden = true
    }

    override init(frame: NSRect, textContainer: NSTextContainer?) {
        super.init(frame: frame, textContainer: textContainer)
    }

    required init?(coder: NSCoder) { nil }

    /// The "@" word that ends at the insertion point, such as "@Ale" or "@Alex S".
    private var mentionRange: NSRange? {
        let selection = selectedRange()
        guard selection.length == 0 else { return nil }
        let text = string as NSString
        let end = selection.location
        var start = end
        while start > 0, end - start < 64 {
            start -= 1
            let character = text.character(at: start)
            if character == 10 || character == 13 { return nil }
            guard character == 64 else { continue }  // "@"
            let previous = start == 0 ? nil : UnicodeScalar(text.character(at: start - 1))
            let begins = previous.map(CharacterSet.whitespacesAndNewlines.contains) ?? true
            return begins ? NSRange(location: start, length: end - start) : nil
        }
        return nil
    }

    /// People whose name starts with the query, then those with a word that starts
    /// with it, then those that contain it.
    private func ranked(_ query: String) -> [String] {
        guard !query.isEmpty else { return people }
        var ranks: [[String]] = [[], [], []]
        for name in people {
            guard let match = name.range(of: query, options: [.caseInsensitive, .diacriticInsensitive]) else {
                continue
            }
            if match.lowerBound == name.startIndex {
                ranks[0].append(name)
            } else if name[name.index(before: match.lowerBound)].isWhitespace
                        || name[name.index(before: match.lowerBound)] == "-" {
                ranks[1].append(name)
            } else {
                ranks[2].append(name)
            }
        }
        return ranks.flatMap { $0 }
    }

    override func didChangeText() {
        super.didChangeText()
        updateSuggestions()
    }

    override func setSelectedRanges(_ ranges: [NSValue], affinity: NSSelectionAffinity, stillSelecting: Bool) {
        super.setSelectedRanges(ranges, affinity: affinity, stillSelecting: stillSelecting)
        if !stillSelecting { updateSuggestions() }
    }

    override func doCommand(by selector: Selector) {
        if suggestionsVisible {
            switch selector {
            case #selector(moveDown(_:)): return moveSelection(by: 1)
            case #selector(moveUp(_:)): return moveSelection(by: -1)
            case #selector(insertNewline(_:)), #selector(insertTab(_:)): return insertSelection()
            case #selector(cancelOperation(_:)):
                dismissed = mentionRange?.location
                return hideSuggestions()
            default: break
            }
        }
        super.doCommand(by: selector)
    }

    private func updateSuggestions() {
        guard let range = mentionRange else {
            dismissed = nil
            return hideSuggestions()
        }
        if dismissed != range.location { dismissed = nil }
        let query = String((string as NSString).substring(with: range).dropFirst())
        let found = dismissed == nil ? ranked(query) : []
        guard !found.isEmpty else {
            matches = []
            return hideSuggestions()
        }
        let picked = pickedWithArrows ? selectedSuggestion : nil
        matches = found
        list.reloadData()
        let row = picked.flatMap { matches.firstIndex(of: $0) } ?? 0
        list.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        list.scrollRowToVisible(row)
        placeSuggestions(below: range)
    }

    private func placeSuggestions(below range: NSRange) {
        guard let container = suggestions.superview else { return }
        let height = CGFloat(min(matches.count, Self.visibleRows)) * list.rowHeight + 2
        let width = min(260, container.bounds.width)
        // The caret line in the container's coordinates.
        var line = NSRect(x: 0, y: 0, width: 1, height: 16)
        if let window {
            let screen = firstRect(forCharacterRange: range, actualRange: nil)
            line = container.convert(window.convertFromScreen(screen), from: nil)
            if !container.isFlipped { line.origin.y = container.bounds.height - line.maxY }
        }
        let x = min(max(0, line.minX), container.bounds.width - width)
        let below = line.maxY + 2
        let y = below + height <= container.bounds.height ? below : max(0, line.minY - height - 2)
        suggestions.frame = NSRect(x: x, y: y, width: width, height: height)
        suggestions.isHidden = false
    }

    private func hideSuggestions() {
        suggestions.isHidden = true
        pickedWithArrows = false
    }

    private func moveSelection(by offset: Int) {
        guard !matches.isEmpty else { return }
        let row = min(max(0, list.selectedRow + offset), matches.count - 1)
        pickedWithArrows = true
        list.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        list.scrollRowToVisible(row)
    }

    private func insertSelection() {
        guard let range = mentionRange, let name = selectedSuggestion else { return hideSuggestions() }
        insertText("@\(name) ", replacementRange: range)
        hideSuggestions()
    }

    @objc private func choose(_ sender: Any?) {
        guard list.clickedRow >= 0 else { return }
        list.selectRowIndexes(IndexSet(integer: list.clickedRow), byExtendingSelection: false)
        insertSelection()
        window?.makeFirstResponder(self)
    }

    func numberOfRows(in tableView: NSTableView) -> Int { matches.count }

    func tableView(_ tableView: NSTableView, viewFor column: NSTableColumn?, row: Int) -> NSView? {
        let label = tableView.makeView(withIdentifier: Self.cell, owner: self) as? NSTextField
            ?? NSTextField(labelWithString: "")
        label.identifier = Self.cell
        label.lineBreakMode = .byTruncatingTail
        label.stringValue = matches[row]
        return label
    }
}
