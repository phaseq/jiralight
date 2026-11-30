import AppKit
import ImageIO
import Quartz

final class JiraWindow: NSObject, NSApplicationDelegate, NSTableViewDataSource, NSTableViewDelegate {
    private let window = JiraMainWindow(contentRect: NSRect(x: 0, y: 0, width: 1120, height: 720),
                                  styleMask: [.titled, .closable, .miniaturizable, .resizable],
                                  backing: .buffered, defer: false)
    private let table = NSTableView()
    private let split = IssueSplitView()
    private let issuePane = NSView()
    private let sprint = NSPopUpButton()
    private let assignee = NSPopUpButton()
    private let notice = NSTextField(labelWithString: "")
    private let today = NSTextField(labelWithString: "Today · —")
    private let worklogQueue = DispatchQueue(label: "Jira worklog totals", qos: .utility)
    private var worklogTicket = UUID()
    private let workflowQueue = DispatchQueue(label: "Jira workflow lookup", qos: .utility)
    private let peopleQueue = DispatchQueue(label: "Jira people", qos: .utility)
    private let prefetchQueue = DispatchQueue(label: "Jira issue prefetch", qos: .utility)
    /// Names offered for mentions. Loaded once per connection.
    private var people: [String] = []
    private var peopleStatus = "Loading people to mention…"
    private var workflowTicket = UUID()
    private var workflowPending: ArraySlice<JSONObject> = []
    private var pendingState: String?
    private let detail = NSStackView()
    private let detailScroll = NSScrollView()
    private var refresh: NSButton!
    private var status: NSButton!
    private var points: NSButton!
    private var work: NSButton!
    private var live: NSButton!

    private let queue = DispatchQueue(label: "Jira requests", qos: .userInitiated)
    private let previews: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "Jira image previews"
        queue.qualityOfService = .utility
        queue.maxConcurrentOperationCount = 3
        return queue
    }()
    private let downloads = DispatchQueue(label: "Jira downloads", qos: .utility)
    private var downloadingAll = false
    private weak var bulkButton: NSButton?
    private let mediaQueue = DispatchQueue(label: "Jira image lookup", qos: .utility)
    private var mediaRequest: DispatchWorkItem?
    private var connection: JiraConnection?
    private var settings = ConnectionSettings.saved
    private var viewFilters = ConnectionSettings.saved.filters
    private var sprints: [JSONObject] = []
    private var allIssues: [JSONObject] = []
    private var visibleIssues: [JSONObject] = []
    private var assignees: [String?] = [nil]
    private var loadedSprint: UInt64?
    private var detailTicket = UUID()
    private var detailRequest: DispatchWorkItem?
    private var imageViews: [String: [ImageHolder]] = [:]
    private var attachmentNames: [String: String] = [:]
    /// The shown issue's Changelog as plain text, or nil when it is unknown or the board has none.
    private var changelog: String?
    private var changelogFormatted = false
    /// Cached files from `attachment_file`, by attachment ID.
    private var openedFiles: [String: URL] = [:]
    /// The issue whose files Quick Look lists.
    private var previewIssue: String?
    private var boardTicket = UUID()
    private var canEditPoints = false
    private var updatingTable = false
    private var loadingBoard = false
    private var editingIssue = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        makeMenu()
        layout()
        // The daily total starts over at local midnight and when the time zone changes.
        for name in [Notification.Name.NSCalendarDayChanged, .NSSystemTimeZoneDidChange] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                self?.refreshToday(reset: true)
            }
        }
        window.title = "JiraLight"
        window.minSize = NSSize(width: 825, height: 465)
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate()
        if let token = settings.token(),
           let saved = try? JiraConnection(settings: settings, token: token) {
            connection = saved
            loadPeople()
            loadSprints()
        } else {
            showSettings()
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    func applicationWillTerminate(_ notification: Notification) {
        // Releasing the session deletes Quick Look files cached for more than a day.
        connection = nil
    }

    private func makeMenu() {
        let bar = NSMenu()
        let app = NSMenuItem()
        let appMenu = NSMenu()
        appMenu.addItem(withTitle: "Connection Settings…", action: #selector(showSettings), keyEquivalent: ",").target = self
        appMenu.addItem(.separator())
        appMenu.addItem(withTitle: "Quit JiraLight", action: #selector(NSApp.terminate(_:)), keyEquivalent: "q")
        app.submenu = appMenu
        bar.addItem(app)
        let edit = NSMenuItem()
        let editMenu = NSMenu(title: "Edit")
        for (title, action, key) in [("Cut", "cut:", "x"), ("Copy", "copy:", "c"),
                                     ("Paste", "paste:", "v"), ("Select All", "selectAll:", "a")] {
            editMenu.addItem(withTitle: title, action: NSSelectorFromString(action), keyEquivalent: key)
        }
        edit.submenu = editMenu
        bar.addItem(edit)
        let board = NSMenuItem()
        let boardMenu = NSMenu(title: "Sprint")
        boardMenu.addItem(withTitle: "Refresh", action: #selector(reloadSprints), keyEquivalent: "r").target = self
        board.submenu = boardMenu
        bar.addItem(board)
        NSApp.mainMenu = bar
    }

    private func layout() {
        let root = NSView()
        window.contentView = root
        split.frame = root.bounds
        split.autoresizingMask = [.width, .height]
        root.addSubview(split)

        let board = NSView(frame: split.bounds)
        split.addArrangedSubview(board)
        window.closeIssue = { [weak self] in
            guard let self, self.selectedKey != nil else { return false }
            self.closeIssue()
            return true
        }

        sprint.target = self
        sprint.action = #selector(selectSprint)
        sprint.setAccessibilityLabel("Sprint")
        sprint.addItem(withTitle: "No sprint selected")
        sprint.menu?.autoenablesItems = false
        sprint.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        sprint.widthAnchor.constraint(lessThanOrEqualToConstant: 230).isActive = true
        assignee.target = self
        assignee.action = #selector(filter)
        assignee.setAccessibilityLabel("Assignee filter")
        assignee.addItem(withTitle: "All Assignees")
        assignee.menu?.autoenablesItems = false
        assignee.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        assignee.widthAnchor.constraint(lessThanOrEqualToConstant: 170).isActive = true
        refresh = button("Refresh", #selector(reloadSprints))
        let connectionButton = button("Settings…", #selector(showSettings))
        let filters = horizontal([sprint, assignee, refresh, connectionButton])

        status = button("Change State…", #selector(changeStatus))
        points = button("Story Points…", #selector(changePoints))
        work = button("Log Work…", #selector(logWork))
        live = button("Open in Jira", #selector(openJira))
        let actions = horizontal([status, points, work])

        let columns: [(String, String, CGFloat, CGFloat)] = [
            ("key", "Issue", 95, 78), ("summary", "Summary", 255, 115),
            ("status", "State", 100, 72), ("assignee", "Assignee", 125, 78),
            ("points", "Points", 55, 48)
        ]
        for (id, title, width, minimum) in columns {
            let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier(id))
            column.title = title
            column.width = width
            column.minWidth = minimum
            column.resizingMask = id == "summary" ? [.autoresizingMask, .userResizingMask] : [.userResizingMask]
            table.addTableColumn(column)
        }
        table.usesAlternatingRowBackgroundColors = true
        table.columnAutoresizingStyle = .sequentialColumnAutoresizingStyle
        table.rowHeight = 24
        table.dataSource = self
        table.delegate = self
        table.allowsMultipleSelection = false
        table.allowsEmptySelection = true
        let tableScroll = NSScrollView()
        tableScroll.documentView = table
        tableScroll.hasVerticalScroller = true
        tableScroll.hasHorizontalScroller = true
        tableScroll.borderType = .bezelBorder

        notice.textColor = .secondaryLabelColor
        notice.lineBreakMode = .byTruncatingTail
        notice.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        today.alignment = .right
        today.font = .monospacedDigitSystemFont(ofSize: 13, weight: .semibold)
        today.setContentCompressionResistancePriority(.required, for: .horizontal)
        let footer = horizontal([notice, today])
        let left = NSStackView(views: [filters, actions, tableScroll, footer])
        left.orientation = .vertical
        left.alignment = .leading
        left.spacing = 10
        pin(left, to: board, inset: 14)
        filters.widthAnchor.constraint(lessThanOrEqualTo: left.widthAnchor).isActive = true
        tableScroll.widthAnchor.constraint(equalTo: left.widthAnchor).isActive = true
        footer.widthAnchor.constraint(equalTo: left.widthAnchor).isActive = true

        detail.orientation = .vertical
        detail.alignment = .leading
        detail.spacing = 8
        detail.edgeInsets = NSEdgeInsets(top: 18, left: 18, bottom: 20, right: 18)
        detail.translatesAutoresizingMaskIntoConstraints = false
        detailScroll.hasVerticalScroller = true
        // A flipped document view keeps short content at the top of the scroll area.
        let document = TopAlignedView()
        document.addSubview(detail)
        detailScroll.documentView = document
        document.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            document.widthAnchor.constraint(equalTo: detailScroll.contentView.widthAnchor),
            document.leadingAnchor.constraint(equalTo: detailScroll.contentView.leadingAnchor),
            document.topAnchor.constraint(equalTo: detailScroll.contentView.topAnchor),
            document.heightAnchor.constraint(greaterThanOrEqualTo: detailScroll.contentView.heightAnchor),
            detail.leadingAnchor.constraint(equalTo: document.leadingAnchor),
            detail.trailingAnchor.constraint(equalTo: document.trailingAnchor),
            detail.topAnchor.constraint(equalTo: document.topAnchor),
            detail.bottomAnchor.constraint(lessThanOrEqualTo: document.bottomAnchor)
        ])
        document.setContentHuggingPriority(.init(1), for: .vertical)
        // The document is as tall as the details or the visible area, whichever is taller.
        // Only the document is pulled toward the visible height, so short details keep
        // their natural height instead of stretching rows of the Details table.
        let fitHeight = document.heightAnchor.constraint(equalTo: detailScroll.contentView.heightAnchor)
        fitHeight.priority = .init(1)
        fitHeight.isActive = true
        let close = button("Close Details", #selector(closeIssue))
        let detailActions = horizontal([NSView(), live, close])
        detailActions.translatesAutoresizingMaskIntoConstraints = false
        detailScroll.translatesAutoresizingMaskIntoConstraints = false
        issuePane.addSubview(detailActions)
        issuePane.addSubview(detailScroll)
        NSLayoutConstraint.activate([
            detailActions.topAnchor.constraint(equalTo: issuePane.topAnchor, constant: 8),
            detailActions.leadingAnchor.constraint(equalTo: issuePane.leadingAnchor, constant: 18),
            detailActions.trailingAnchor.constraint(equalTo: issuePane.trailingAnchor, constant: -18),
            detailScroll.topAnchor.constraint(equalTo: detailActions.bottomAnchor, constant: 2),
            detailScroll.leadingAnchor.constraint(equalTo: issuePane.leadingAnchor),
            detailScroll.trailingAnchor.constraint(equalTo: issuePane.trailingAnchor),
            detailScroll.bottomAnchor.constraint(equalTo: issuePane.bottomAnchor)
        ])
        updateActions()
    }

    private func pin(_ view: NSView, to parent: NSView, inset: CGFloat) {
        view.translatesAutoresizingMaskIntoConstraints = false
        parent.addSubview(view)
        NSLayoutConstraint.activate([
            view.topAnchor.constraint(equalTo: parent.topAnchor, constant: inset),
            view.leadingAnchor.constraint(equalTo: parent.leadingAnchor, constant: inset),
            view.trailingAnchor.constraint(equalTo: parent.trailingAnchor, constant: -inset),
            view.bottomAnchor.constraint(equalTo: parent.bottomAnchor, constant: -inset)
        ])
    }

    private func horizontal(_ views: [NSView]) -> NSStackView {
        let stack = NSStackView(views: views)
        stack.orientation = .horizontal
        stack.alignment = .centerY
        stack.spacing = 8
        return stack
    }

    private func button(_ title: String, _ action: Selector) -> NSButton {
        let button = NSButton(title: title, target: self, action: action)
        button.bezelStyle = .rounded
        return button
    }

    private func request(_ command: String, _ args: JSONObject = [:], on worker: DispatchQueue? = nil,
                         completion: @escaping (Result<Any, Error>) -> Void) {
        guard let connection else { return }
        (worker ?? queue).async { [weak self] in
            let result = Result { try connection.run(command, args) }
            DispatchQueue.main.async { [weak self] in
                guard self?.connection === connection else { return }
                completion(result)
            }
        }
    }

    @objc private func showSettings() {
        let site = input(settings.site, placeholder: "https://team.atlassian.net")
        let email = input(settings.email, placeholder: "name@example.com")
        let board = input(settings.board, placeholder: "Board ID from /boards/…")
        let cloud = input(settings.cloudID, placeholder: "Required for scoped tokens")
        let token = NSSecureTextField(string: settings.token() ?? "")
        token.placeholderString = "Atlassian API token"
        let fields = [("Site", site), ("Email", email), ("API token", token),
                      ("Board ID", board), ("Cloud ID", cloud)]
        guard showForm("Jira Connection", button: "Connect", fields: fields) else { return }
        let next = ConnectionSettings(site: site.stringValue, email: email.stringValue,
                                      board: board.stringValue, cloudID: cloud.stringValue)
        let secret = token.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            let client = try JiraConnection(settings: next, token: secret)
            try next.saveToken(secret)
            next.save()
            settings = next
            viewFilters = next.filters
            pendingState = nil
            workflowTicket = UUID()
            workflowPending = []
            today.stringValue = "Today · —"
            today.toolTip = nil
            connection = client
            loadPeople()
            editingIssue = false
            downloadingAll = false
            loadingBoard = false
            sprints = []
            sprint.removeAllItems()
            loadedSprint = nil
            clearIssues()
            loadSprints()
        } catch { showError(error) }
    }

    @objc private func reloadSprints() {
        guard let connection, !editingIssue, !loadingBoard else { return }
        detailTicket = UUID()
        detailRequest?.cancel()
        mediaRequest?.cancel()
        previews.cancelAllOperations()
        _ = try? connection.run("clear_cache")
        loadSprints()
    }

    private func loadSprints() {
        refreshToday()
        let ticket = UUID()
        boardTicket = ticket
        loadingBoard = true
        updateActions()
        notice.stringValue = "Loading sprints…"
        let wanted = loadedSprint ?? viewFilters.sprint
        let args: JSONObject = wanted.map { ["selected": $0] } ?? [:]
        request("sprints", args) { [weak self] result in
            guard let self, self.boardTicket == ticket else { return }
            self.loadingBoard = false
            switch result {
            case .success(let value):
                self.sprints = value as? [JSONObject] ?? []
                self.sprint.removeAllItems()
                for item in self.sprints {
                    let name = item["name"] as? String ?? "Sprint"
                    let title = item["state"] as? String == "closed" ? "\(name) (Closed)" : name
                    self.sprint.menu?.addItem(NSMenuItem(title: title, action: nil, keyEquivalent: ""))
                }
                if let index = self.sprints.firstIndex(where: { self.sprintID($0) == wanted }) {
                    self.sprint.selectItem(at: index)
                } else if !self.sprints.isEmpty {
                    self.sprint.selectItem(at: 0)
                } else {
                    self.sprint.addItem(withTitle: "No active or upcoming sprints")
                }
                self.loadSelectedSprint()
                self.updateActions()
            case .failure(let error):
                self.setNotice(error.localizedDescription)
                self.updateActions()
            }
        }
    }

    private func sprintID(_ data: JSONObject) -> UInt64? { (data["id"] as? NSNumber)?.uint64Value }

    @objc private func selectSprint() {
        let index = sprint.indexOfSelectedItem
        if sprints.indices.contains(index), let id = sprintID(sprints[index]) {
            viewFilters.sprint = id
            settings.filters = viewFilters
        }
        loadSelectedSprint()
    }

    private func loadSelectedSprint() {
        let index = sprint.indexOfSelectedItem
        guard sprints.indices.contains(index), let id = sprintID(sprints[index]) else {
            loadedSprint = nil
            clearIssues()
            setNotice("No active or upcoming sprints.")
            return
        }
        if loadedSprint != id { clearIssues() }
        loadedSprint = id
        loadIssues()
    }

    private func loadIssues() {
        guard let id = loadedSprint else { return }
        let ticket = UUID()
        boardTicket = ticket
        loadingBoard = true
        updateActions()
        setNotice("Loading issues…")
        prefetchDetails(sprint: id)
        request("issues", ["sprint": id]) { [weak self] result in
            guard let self, self.boardTicket == ticket else { return }
            self.loadingBoard = false
            switch result {
            case .success(let value):
                let payload = value as? JSONObject ?? [:]
                self.canEditPoints = payload["can_edit_points"] as? Bool ?? false
                self.allIssues = payload["issues"] as? [JSONObject] ?? []
                self.populateAssignees()
                self.applyFilter()
                self.prefetchWorkflows()
                if self.selectedKey != nil { self.loadDetail() }
            case .failure(let error):
                self.setNotice(error.localizedDescription)
            }
            self.updateActions()
        }
    }

    private func populateAssignees() {
        let old = viewFilters.assignee
        var names: [String: String] = [:]
        for issue in allIssues {
            let id = issue["assignee_id"] as? String ?? ""
            names[id] = issue["assignee"] as? String ?? "Unassigned"
        }
        if let old, names[old] == nil {
            names[old] = viewFilters.assigneeName ?? (old.isEmpty ? "Unassigned" : "Saved assignee")
        }
        let sorted = names.sorted {
            let order = $0.value.localizedStandardCompare($1.value)
            return order == .orderedSame ? $0.key < $1.key : order == .orderedAscending
        }
        assignees = [nil] + sorted.map { Optional($0.key) }
        assignee.removeAllItems()
        assignee.addItem(withTitle: "All Assignees")
        for item in sorted {
            // NSPopUpButton.addItem replaces entries with matching titles.
            let entry = NSMenuItem(title: item.value, action: nil, keyEquivalent: "")
            assignee.menu?.addItem(entry)
        }
        assignee.selectItem(at: assignees.firstIndex(of: old) ?? 0)
    }

    private func clearIssues() {
        pendingState = nil
        workflowTicket = UUID()
        workflowPending = []
        allIssues = []
        canEditPoints = false
        populateAssignees()
        applyFilter()
    }

    @objc private func filter() {
        let index = assignee.indexOfSelectedItem
        if assignees.indices.contains(index) {
            viewFilters.assignee = assignees[index]
            viewFilters.assigneeName = viewFilters.assignee == nil ? nil : assignee.titleOfSelectedItem
            settings.filters = viewFilters
        }
        applyFilter()
    }

    private func applyFilter() {
        let previous = selectedKey
        let index = assignee.indexOfSelectedItem
        let filter = assignees.indices.contains(index) ? assignees[index] : nil
        visibleIssues = allIssues.filter { filter == nil || ($0["assignee_id"] as? String ?? "") == filter }
        updatingTable = true
        table.reloadData()
        if let previous, let row = visibleIssues.firstIndex(where: { ($0["key"] as? String) == previous }) {
            table.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
        } else {
            table.deselectAll(nil)
            pendingState = nil
            detailTicket = UUID()
            detailRequest?.cancel()
            resetDetail()
        }
        updatingTable = false
        setNotice(visibleIssues.isEmpty ? "No issues match this view." : "\(visibleIssues.count) of \(allIssues.count) issues")
        updateActions()
    }

    func numberOfRows(in tableView: NSTableView) -> Int { visibleIssues.count }

    func tableView(_ tableView: NSTableView, viewFor column: NSTableColumn?, row: Int) -> NSView? {
        guard let id = column?.identifier, visibleIssues.indices.contains(row) else { return nil }
        let cell: NSTableCellView
        if let reused = table.makeView(withIdentifier: id, owner: self) as? NSTableCellView {
            cell = reused
        } else {
            cell = NSTableCellView()
            cell.identifier = id
            let label = NSTextField(labelWithString: "")
            label.lineBreakMode = .byTruncatingTail
            label.translatesAutoresizingMaskIntoConstraints = false
            cell.addSubview(label)
            cell.textField = label
            NSLayoutConstraint.activate([
                label.leadingAnchor.constraint(equalTo: cell.leadingAnchor, constant: 5),
                label.trailingAnchor.constraint(equalTo: cell.trailingAnchor, constant: -5),
                label.centerYAnchor.constraint(equalTo: cell.centerYAnchor)
            ])
        }
        let value = visibleIssues[row][id.rawValue]
        cell.textField?.stringValue = value as? String ?? (value as? NSNumber)?.stringValue
            ?? (id.rawValue == "assignee" ? "Unassigned" : "")
        return cell
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !updatingTable else { return }
        if pendingState != selectedKey { pendingState = nil }
        if let key = selectedKey { prioritizeWorkflow(key) }
        updateActions()
        loadDetail()
    }

    @objc private func closeIssue() {
        table.deselectAll(nil)
        window.makeFirstResponder(table)
    }

    private var selectedIssue: JSONObject? {
        visibleIssues.indices.contains(table.selectedRow) ? visibleIssues[table.selectedRow] : nil
    }
    private var selectedKey: String? { selectedIssue?["key"] as? String }

    private func updateActions() {
        let selected = selectedKey != nil
        split.setIssuePane(issuePane, visible: selected)
        let canEdit = selected && !editingIssue && !loadingBoard
        sprint.isEnabled = !sprints.isEmpty && !editingIssue && !loadingBoard
        assignee.isEnabled = !allIssues.isEmpty || viewFilters.assignee != nil
        refresh.isEnabled = connection != nil && !editingIssue && !loadingBoard
        status.isEnabled = canEdit
        points.isEnabled = canEdit && canEditPoints
        work.isEnabled = canEdit
        live.isEnabled = selected
    }

    private func loadDetail(keepingPosition: Bool = false) {
        let position = keepingPosition ? detailScroll.contentView.bounds.origin : nil
        let ticket = UUID()
        detailTicket = ticket
        detailRequest?.cancel()
        guard let issue = selectedIssue, let key = issue["key"] as? String, let connection else {
            resetDetail()
            return
        }
        if let cached = (try? connection.run("cached_detail", issue)) as? JSONObject {
            showDetail(cached, ticket: ticket, position: position)
            return
        }
        resetDetail()
        showIssueHeader(issue)
        detailText("Loading issue details…", color: .secondaryLabelColor)
        let fetch = DispatchWorkItem { [weak self] in
            let result = Result { try connection.run("detail", ["key": key]) }
            DispatchQueue.main.async { [weak self] in
                guard let self, self.detailTicket == ticket, self.connection === connection else { return }
                switch result {
                case .success(let value):
                    if let issue = value as? JSONObject { self.showDetail(issue, ticket: ticket, position: position) }
                case .failure(let error):
                    self.resetDetail(error.localizedDescription)
                }
            }
        }
        detailRequest = fetch
        queue.async(execute: fetch)
    }

    private func resetDetail(_ text: String = "") {
        mediaRequest?.cancel()
        previews.cancelAllOperations()
        imageViews.removeAll()
        bulkButton = nil
        changelog = nil
        changelogFormatted = false
        for view in detail.arrangedSubviews { detail.removeArrangedSubview(view); view.removeFromSuperview() }
        detailScroll.contentView.scroll(to: .zero)
        detailScroll.reflectScrolledClipView(detailScroll.contentView)
        if !text.isEmpty { detailText(text) }
    }

    private func wrappingLabel(_ text: String, style: NSFont = .systemFont(ofSize: 13),
                               color: NSColor = .labelColor) -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: text)
        label.font = style
        label.textColor = color
        label.isSelectable = true
        label.lineBreakMode = .byWordWrapping
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return label
    }

    private func detailText(_ text: String, style: NSFont = .systemFont(ofSize: 13),
                            color: NSColor = .labelColor, in group: NSStackView? = nil) {
        let label = wrappingLabel(text, style: style, color: color)
        let stack = group ?? detail
        stack.addArrangedSubview(label)
        let padding = stack.edgeInsets.left + stack.edgeInsets.right
        label.widthAnchor.constraint(lessThanOrEqualTo: stack.widthAnchor, constant: -padding).isActive = true
    }

    private func title(_ text: String) {
        if let above = detail.arrangedSubviews.last { detail.setCustomSpacing(16, after: above) }
        detailText(text, style: .systemFont(ofSize: 15, weight: .semibold))
    }

    private func divider(in stack: NSStackView) -> NSBox {
        let line = NSBox()
        line.boxType = .separator
        stack.addArrangedSubview(line)
        let padding = stack.edgeInsets.left + stack.edgeInsets.right
        line.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -padding).isActive = true
        return line
    }

    private func showFields(_ fields: [[String]]) {
        let rows: [[NSView]] = fields.filter { $0.count == 2 }.map { field in
            let value = wrappingLabel(field[1].isEmpty ? "—" : field[1])
            var shown: NSView = value
            if field[0] == "Changelog" && changelog != nil {
                let edit = button("Edit…", #selector(editChangelog))
                edit.isBordered = false
                edit.contentTintColor = .linkColor
                edit.setAccessibilityLabel("Edit Changelog")
                edit.setContentHuggingPriority(.required, for: .horizontal)
                let row = horizontal([value, NSView(), edit])
                row.alignment = .firstBaseline
                shown = row
            }
            return [wrappingLabel(field[0], style: .systemFont(ofSize: 12, weight: .medium), color: .secondaryLabelColor),
                    shown]
        }
        guard !rows.isEmpty else { return }
        title("Details")
        let grid = NSGridView(views: rows)
        grid.rowSpacing = 6
        grid.columnSpacing = 14
        grid.yPlacement = .top
        grid.column(at: 0).width = 95
        grid.column(at: 1).xPlacement = .fill
        detail.addArrangedSubview(grid)
        grid.widthAnchor.constraint(equalTo: detail.widthAnchor, constant: -36).isActive = true
        detail.setCustomSpacing(18, after: grid)
    }

    private func commentGroup(_ comment: JSONObject) -> NSStackView {
        let group = NSStackView()
        group.orientation = .vertical
        group.alignment = .leading
        group.spacing = 5
        // Replies sit below the comment that starts their thread, as in Jira.
        let indent: CGFloat = comment["reply"] as? Bool == true ? 24 : 0
        group.edgeInsets = NSEdgeInsets(top: 0, left: indent, bottom: 10, right: 0)
        detail.addArrangedSubview(group)
        group.widthAnchor.constraint(equalTo: detail.widthAnchor, constant: -36).isActive = true

        group.setCustomSpacing(9, after: divider(in: group))
        let author = comment["author"] as? String ?? "Unknown author"
        let name = wrappingLabel(author, style: .systemFont(ofSize: 13, weight: .semibold))
        let reply = ItemButton(title: "Reply", target: self, action: #selector(replyToComment(_:)))
        reply.item = comment
        reply.isBordered = false
        reply.contentTintColor = .linkColor
        reply.setAccessibilityLabel("Reply to \(author)")
        let header = horizontal([name, NSView(), reply])
        group.addArrangedSubview(header)
        header.widthAnchor.constraint(equalTo: group.widthAnchor, constant: -indent).isActive = true
        if let created = comment["created"] as? NSNumber {
            let date = Date(timeIntervalSince1970: created.doubleValue / 1000)
            detailText(date.formatted(date: .abbreviated, time: .shortened), style: .systemFont(ofSize: 11),
                       color: .secondaryLabelColor, in: group)
        }
        if let header = group.arrangedSubviews.last { group.setCustomSpacing(8, after: header) }
        return group
    }

    private func showIssueHeader(_ issue: JSONObject) {
        let key = issue["key"] as? String ?? ""
        let state = issue["status"] as? String ?? ""
        let priority = issue["priority"] as? String ?? ""
        let eyebrow = [key, state, priority.isEmpty ? "" : "\(priority) priority"].filter { !$0.isEmpty }
        detailText(eyebrow.joined(separator: "  ·  "), style: .systemFont(ofSize: 12, weight: .medium),
                   color: .secondaryLabelColor)
        detailText(issue["summary"] as? String ?? "", style: .systemFont(ofSize: 22, weight: .semibold))
    }

    private func showDetail(_ issue: JSONObject, ticket: UUID, position: NSPoint? = nil) {
        resetDetail()
        showIssueHeader(issue)
        title("Description")
        showBlocks(issue["description"] as? [JSONObject] ?? [], empty: "No description.", ticket: ticket)
        changelog = issue["changelog"] as? String
        changelogFormatted = issue["changelog_formatted"] as? Bool == true
        showFields(issue["fields"] as? [[String]] ?? [])
        showAttachments(issue["attachments"] as? [JSONObject] ?? [])

        let comments = issue["comments"] as? [JSONObject] ?? []
        let add = button("Add Comment…", #selector(addComment))
        sectionHeader(comments.isEmpty ? "Comments" : "Comments (\(comments.count))", action: add)
        if comments.isEmpty { detailText("No comments.", color: .secondaryLabelColor) }
        for comment in comments {
            let group = commentGroup(comment)
            showBlocks(comment["blocks"] as? [JSONObject] ?? [], empty: "Empty comment.", ticket: ticket, in: group)
        }
        if let plan = issue["inline_media"] as? JSONObject { resolveImages(plan, ticket: ticket) }
        if let position {
            detailScroll.documentView?.layoutSubtreeIfNeeded()
            detailScroll.documentView?.scroll(position)
        }
    }

    private func sectionHeader(_ text: String, action: NSButton) {
        let label = wrappingLabel(text, style: .systemFont(ofSize: 15, weight: .semibold))
        if let above = detail.arrangedSubviews.last { detail.setCustomSpacing(16, after: above) }
        let row = horizontal([label, NSView(), action])
        detail.addArrangedSubview(row)
        row.widthAnchor.constraint(equalTo: detail.widthAnchor, constant: -36).isActive = true
    }

    private func showAttachments(_ attachments: [JSONObject]) {
        if attachments.isEmpty {
            title("Attachments")
            detailText("No attachments.", color: .secondaryLabelColor)
            return
        }
        let bulk = button("Download All", #selector(downloadAll))
        bulk.isEnabled = !downloadingAll
        bulkButton = bulk
        sectionHeader("Attachments (\(attachments.count))", action: bulk)

        attachmentNames = [:]
        for item in attachments {
            if let id = item["id"] as? String, let name = item["name"] as? String { attachmentNames[id] = name }
        }
        for item in attachments {
            guard item["id"] is String, let filename = item["name"] as? String else { continue }
            let download = ItemButton(title: filename, target: self, action: #selector(downloadAttachment(_:)))
            download.item = item
            download.bezelStyle = .rounded
            download.toolTip = filename
            let size = (item["size"] as? NSNumber)?.int64Value.formatted(.byteCount(style: .file)) ?? ""
            let metadata = wrappingLabel(size, style: .systemFont(ofSize: 11), color: .secondaryLabelColor)
            metadata.setContentCompressionResistancePriority(.required, for: .horizontal)
            download.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            let row = horizontal([download, NSView(), metadata])
            detail.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: detail.widthAnchor, constant: -36).isActive = true
        }
    }

    private func showBlocks(_ blocks: [JSONObject], empty: String, ticket: UUID, in group: NSStackView? = nil) {
        let stack = group ?? detail
        if blocks.isEmpty { detailText(empty, color: .secondaryLabelColor, in: group) }
        for block in blocks {
            switch block["kind"] as? String {
            case "text":
                showTextBlock(block, in: stack)
            case "image", "pending_image":
                if let id = block["id"] as? String {
                    addImage(id, alt: block["alt"] as? String ?? "Embedded image",
                             pending: block["kind"] as? String == "pending_image", ticket: ticket, in: stack)
                }
            case "rule":
                _ = divider(in: stack)
            default:
                break
            }
        }
    }

    private func showTextBlock(_ block: JSONObject, in stack: NSStackView) {
        let kind = block["style"] as? String ?? "paragraph"
        let heading = kind == "heading"
        let code = kind == "code"
        let inset = code || kind == "quote" || kind == "table_row"
        let body = block["text"] as? String ?? ""
        let runs = block["runs"] as? [JSONObject] ?? []
        let size: CGFloat = heading ? 15 : 13
        if runs.isEmpty && !inset {
            if heading, let above = stack.arrangedSubviews.last { stack.setCustomSpacing(12, after: above) }
            detailText(body, style: heading ? .systemFont(ofSize: size, weight: .semibold) : .systemFont(ofSize: size), in: stack)
            return
        }

        let paragraph = NSMutableParagraphStyle()
        paragraph.lineSpacing = 2
        paragraph.lineBreakMode = .byWordWrapping
        let formatted = NSMutableAttributedString(string: "")
        for run in runs.isEmpty ? [["text": body]] : runs {
            var font = code || run["code"] as? Bool == true
                ? NSFont.monospacedSystemFont(ofSize: 12, weight: .regular)
                : NSFont.systemFont(ofSize: size, weight: heading || run["bold"] as? Bool == true ? .semibold : .regular)
            if run["italic"] as? Bool == true { font = NSFontManager.shared.convert(font, toHaveTrait: .italicFontMask) }
            var attributes: [NSAttributedString.Key: Any] = [
                .font: font, .foregroundColor: NSColor.labelColor, .paragraphStyle: paragraph
            ]
            if let href = run["href"] as? String, let url = URL(string: href) { attributes[.link] = url }
            if run["strike"] as? Bool == true { attributes[.strikethroughStyle] = NSUnderlineStyle.single.rawValue }
            if run["code"] as? Bool == true && !code { attributes[.backgroundColor] = NSColor.quaternaryLabelColor }
            formatted.append(NSAttributedString(string: run["text"] as? String ?? "", attributes: attributes))
        }
        let padding = stack.edgeInsets.left + stack.edgeInsets.right
        let width = stack.frame.width > padding ? stack.frame.width - padding : max(270, detailScroll.contentView.bounds.width - 36)
        let view = DetailTextView(formatted, width: width, inset: inset)
        stack.addArrangedSubview(view)
        view.widthAnchor.constraint(equalTo: stack.widthAnchor, constant: -padding).isActive = true
    }

    private func addImage(_ id: String, alt: String, pending: Bool, ticket: UUID, in stack: NSStackView) {
        let holder = ImageHolder()
        holder.alt = alt
        holder.stack = stack
        holder.orientation = .vertical
        holder.alignment = .leading
        holder.isHidden = true
        stack.addArrangedSubview(holder)
        let padding = stack.edgeInsets.left + stack.edgeInsets.right
        holder.widthAnchor.constraint(lessThanOrEqualTo: stack.widthAnchor, constant: -padding).isActive = true
        let first = imageViews[id] == nil
        imageViews[id, default: []].append(holder)
        if first && !pending { loadImage(id, attachment: id, ticket: ticket) }
    }

    private func resolveImages(_ plan: JSONObject, ticket: UUID) {
        guard let connection, let ids = plan["ids"] as? [String] else { return }
        let request = DispatchWorkItem { [weak self] in
            let mapping = (try? connection.run("resolve_media", plan)) as? [String: String] ?? [:]
            DispatchQueue.main.async { [weak self] in
                guard let self, self.detailTicket == ticket else { return }
                for id in ids {
                    if let attachment = mapping[id] {
                        self.loadImage(id, attachment: attachment, ticket: ticket)
                    } else {
                        self.completeImage(id, attachment: nil, thumbnail: nil)
                    }
                }
            }
        }
        mediaRequest = request
        mediaQueue.async(execute: request)
    }

    private func loadImage(_ id: String, attachment: String, ticket: UUID) {
        guard let connection, let first = imageViews[id]?.first else { return }
        previews.addOperation { [weak self, weak first] in
            guard first != nil else { return }
            let encoded = (try? connection.run("preview", ["id": attachment])) as? String
            let data = encoded.flatMap { Data(base64Encoded: $0) }
            let source = data.flatMap { CGImageSourceCreateWithData($0 as CFData, nil) }
            let options = [kCGImageSourceCreateThumbnailFromImageAlways: true,
                           kCGImageSourceCreateThumbnailWithTransform: true,
                           kCGImageSourceShouldCacheImmediately: true,
                           kCGImageSourceThumbnailMaxPixelSize: 900] as [CFString: Any]
            let thumbnail = source.flatMap { CGImageSourceCreateThumbnailAtIndex($0, 0, options as CFDictionary) }
            DispatchQueue.main.async { [weak self] in
                guard let self, self.detailTicket == ticket else { return }
                self.completeImage(id, attachment: attachment, thumbnail: thumbnail)
            }
        }
    }

    private func completeImage(_ id: String, attachment: String?, thumbnail: CGImage?) {
        let image = thumbnail.map { NSImage(cgImage: $0, size: .zero) }
        for holder in imageViews.removeValue(forKey: id) ?? [] {
            guard let image else {
                holder.stack?.removeArrangedSubview(holder)
                holder.removeFromSuperview()
                continue
            }
            holder.isHidden = false
            let view = InlineImageView(image: image)
            view.imageScaling = .scaleProportionallyDown
            view.setAccessibilityLabel(holder.alt)
            if let attachment {
                view.toolTip = "Click to open in Quick Look"
                view.open = { [weak self] in self?.openAttachment(attachment) }
            }
            view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            holder.addArrangedSubview(view)
            view.widthAnchor.constraint(lessThanOrEqualTo: holder.widthAnchor).isActive = true
            view.heightAnchor.constraint(lessThanOrEqualToConstant: 330).isActive = true
        }
    }

    @objc private func downloadAttachment(_ sender: ItemButton) {
        guard let id = sender.item["id"] as? String, let filename = sender.item["name"] as? String else { return }
        let save = NSSavePanel()
        save.nameFieldStringValue = URL(fileURLWithPath: filename).lastPathComponent
        save.beginSheetModal(for: window) { [weak self] response in
            guard let self, response == .OK, let url = save.url else { return }
            sender.isEnabled = false
            self.setNotice("Downloading \(filename)…")
            self.request("download", ["id": id, "path": url.path], on: self.downloads) { result in
                sender.isEnabled = true
                switch result {
                case .success: self.setNotice("Saved \(url.lastPathComponent).")
                case .failure(let error): self.showError(error); self.setNotice(error.localizedDescription)
                }
            }
        }
    }

    /// Shows an attachment in Quick Look. The shared client caches the full file for a day.
    private func openAttachment(_ id: String) {
        // Files opened before need no round trip through the download queue.
        if let url = openedFiles[id], FileManager.default.fileExists(atPath: url.path) {
            showPreview(url)
            return
        }
        let name = attachmentNames[id] ?? "Image"
        let key = selectedKey
        setNotice("Opening \(name)…")
        request("attachment_file", ["id": id, "name": name], on: downloads) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let path as String):
                let url = URL(fileURLWithPath: path)
                self.openedFiles[id] = url
                guard self.selectedKey == key else { return }
                self.setNotice("Opened \(name).")
                self.showPreview(url)
            case .success:
                self.setNotice("Could not open \(name).")
            case .failure(let error):
                self.setNotice(error.localizedDescription)
                self.showError(error)
            }
        }
    }

    /// Quick Look keeps the previews of an issue's opened files as separate items, so switching
    /// back to one only moves the panel's selection instead of rendering the file again.
    private func showPreview(_ url: URL) {
        guard let panel = QLPreviewPanel.shared() else { return }
        if previewIssue != selectedKey {
            previewIssue = selectedKey
            window.previewURLs = []
        }
        var index = window.previewURLs.firstIndex(of: url)
        if index == nil {
            window.previewURLs.append(url)
            index = window.previewURLs.count - 1
            if panel.isVisible { panel.reloadData() }
        }
        guard let index else { return }
        if panel.isVisible {
            if panel.currentPreviewItemIndex != index { panel.currentPreviewItemIndex = index }
        } else {
            window.previewIndex = index
            panel.makeKeyAndOrderFront(nil)
        }
    }

    @objc private func downloadAll() {
        guard !downloadingAll, let key = selectedKey else { return }
        guard let directory = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first else {
            showError(JiraError("Could not locate your Downloads folder."))
            return
        }
        downloadingAll = true
        bulkButton?.isEnabled = false
        setNotice("Downloading \(key) attachments…")
        request("download_all", ["key": key, "directory": directory.path], on: downloads) { [weak self] result in
            guard let self else { return }
            self.downloadingAll = false
            self.bulkButton?.isEnabled = true
            switch result {
            case .success(let value):
                let payload = value as? JSONObject ?? [:]
                let saved = (payload["saved"] as? [String])?.count ?? 0
                let failed = payload["failed"] as? [JSONObject] ?? []
                let outcome = saved == 1 ? "Saved 1 attachment" : "Saved \(saved) attachments"
                self.setNotice(failed.isEmpty ? "\(outcome) to Downloads/\(key)." : "\(outcome). \(failed.count) failed.")
                if !failed.isEmpty {
                    let errors = failed.compactMap { failure -> String? in
                        guard let name = failure["name"] as? String, let error = failure["error"] as? String else { return nil }
                        return "\(name) — \(error)"
                    }
                    self.showError(JiraError(errors.joined(separator: "\n")))
                }
            case .failure(let error):
                self.setNotice(error.localizedDescription)
                self.showError(error)
            }
        }
    }

    @objc private func openJira() {
        guard let key = selectedKey, let site = URL(string: settings.site),
              var parts = URLComponents(url: site, resolvingAgainstBaseURL: false) else { return }
        parts.path = "/browse/\(key)"
        parts.query = nil
        parts.fragment = nil
        if let url = parts.url { NSWorkspace.shared.open(url) }
    }

    @objc private func changePoints() {
        guard let issue = selectedIssue, let key = issue["key"] as? String else { return }
        let field = input((issue["points"] as? NSNumber)?.stringValue ?? "", placeholder: "Leave blank to clear")
        guard showForm("Story Points for \(key)", button: "Save", fields: [("Points", field)]) else { return }
        mutate("points", ["key": key, "value": field.stringValue], message: "Story points saved.")
    }

    @objc private func logWork() {
        guard let key = selectedKey else { return }
        let time = input("", placeholder: "For example, 1h 30m")
        let comment = input("", placeholder: "Optional")
        let started = NSDatePicker()
        started.datePickerElements = [.yearMonthDay, .hourMinute]
        started.dateValue = Date()
        guard showForm("Log Work for \(key)", button: "Log Work",
                       fields: [("Time spent", time), ("Started", started), ("Comment", comment)]) else { return }
        let milliseconds = Int64(started.dateValue.timeIntervalSince1970 * 1000)
        mutate("worklog", ["key": key, "time": time.stringValue, "started": milliseconds,
                           "comment": comment.stringValue], message: "Work logged.", refreshBoard: false)
    }

    @objc private func addComment() { comment(answering: nil) }

    @objc private func replyToComment(_ sender: ItemButton) { comment(answering: sender.item) }

    private func loadPeople() {
        people = []
        peopleStatus = "Loading people to mention…"
        request("users", on: peopleQueue) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let value):
                self.people = (value as? [JSONObject] ?? []).compactMap { $0["name"] as? String }
                self.peopleStatus = "Type @ to mention someone."
            case .failure(let error):
                self.peopleStatus = "People to mention are unavailable. \(error.localizedDescription)"
            }
        }
    }

    /// Adds a comment, or a reply that joins the answered comment's thread.
    /// A reply starts with a mention of the answered author, as in Jira.
    private func comment(answering target: JSONObject?) {
        guard let key = selectedKey, !editingIssue else { return }
        let author = target?["author"] as? String ?? "Unknown author"
        let text = target == nil
            ? composeComment(title: "Add Comment to \(key)", button: "Comment")
            : composeComment(title: "Reply to \(author)", button: "Reply",
                             note: "Your reply joins this comment's thread.", text: "@\(author) ")
        guard let text else { return }
        var args: JSONObject = ["key": key, "text": text]
        if let target, let thread = target["thread"] as? String {
            args["thread"] = thread
            if let id = target["author_id"] as? String, !id.isEmpty {
                args["mentions"] = [["id": id, "name": author]]
            }
        }
        editingIssue = true
        updateActions()
        setNotice("Saving to Jira…")
        request("comment", args) { [weak self] result in
            guard let self else { return }
            self.editingIssue = false
            self.updateActions()
            switch result {
            case .success(let value):
                let outcome = value as? JSONObject ?? [:]
                let threaded = outcome["threaded"] as? Bool == true
                self.setNotice(outcome["reply"] as? Bool != true ? "Comment added."
                               : threaded ? "Reply added." : "Jira added your reply as a new comment.")
                if self.selectedKey == key { self.loadDetail(keepingPosition: true) }
            case .failure(let error):
                self.setNotice(error.localizedDescription)
                self.showError(error)
            }
        }
    }

    private func composeComment(title: String, button: String, note: String = "", text: String = "",
                                mentions: Bool = true) -> String? {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = note
        alert.addButton(withTitle: button)
        alert.addButton(withTitle: "Cancel")
        let composer = CommentComposer(text: text, people: mentions ? people : [], hint: mentions ? peopleStatus : "")
        let editor = composer.editor
        alert.accessoryView = composer
        alert.window.initialFirstResponder = editor
        return alert.runModal() == .alertFirstButtonReturn ? editor.string : nil
    }

    private func refreshToday(reset: Bool = false) {
        guard connection != nil else { return }
        let ticket = UUID()
        worklogTicket = ticket
        if reset { today.stringValue = "Today · —" }
        request("today_work", on: worklogQueue) { [weak self] result in
            guard let self, self.worklogTicket == ticket else { return }
            switch result {
            case .success(let value):
                if let display = (value as? JSONObject)?["display"] as? String {
                    self.today.stringValue = "Today · \(display)"
                    self.today.toolTip = "Your work logged today across Jira issues you can access."
                }
            case .failure(let error):
                self.today.stringValue = "Today · Unavailable"
                self.today.toolTip = error.localizedDescription
            }
        }
    }

    /// Loads the details of the sprint's issues in the background, so opening one needs no
    /// request. It starts together with the sprint's rows. When the rows are already known,
    /// such as after an edit, it skips issues that are cached.
    private func prefetchDetails(sprint: UInt64) {
        var args: JSONObject = ["sprint": sprint]
        let keys = allIssues.compactMap { $0["key"] as? String }
        if !keys.isEmpty { args["keys"] = keys }
        request("prefetch_details", args, on: prefetchQueue) { _ in }
    }

    private func workflowIssue(_ issue: JSONObject) -> JSONObject {
        ["key": issue["key"] as? String ?? "", "status_id": issue["status_id"] as? String ?? ""]
    }

    private func prefetchWorkflows() {
        let ticket = UUID()
        workflowTicket = ticket
        workflowPending = ArraySlice(allIssues.map(workflowIssue))
        if let key = selectedKey { prioritizeWorkflow(key) }
        loadWorkflowBatch(ticket)
    }

    private func prioritizeWorkflow(_ key: String) {
        if let index = workflowPending.firstIndex(where: { $0["key"] as? String == key }),
           index != workflowPending.startIndex {
            let item = workflowPending.remove(at: index)
            workflowPending.insert(item, at: workflowPending.startIndex)
        }
    }

    private func loadWorkflowBatch(_ ticket: UUID) {
        guard !workflowPending.isEmpty else { return }
        let count = min(4, workflowPending.count)
        let batch = Array(workflowPending.prefix(count))
        workflowPending.removeFirst(count)
        request("prefetch_transitions", ["issues": batch], on: workflowQueue) { [weak self] result in
            guard let self, self.workflowTicket == ticket else { return }
            if case .failure(let error) = result, self.pendingState != nil {
                self.pendingState = nil
                self.showError(error)
            }
            self.loadWorkflowBatch(ticket)
            if let key = self.pendingState, key == self.selectedKey, let issue = self.selectedIssue {
                self.presentTransition(issue)
            }
        }
    }

    @objc private func changeStatus() {
        guard let issue = selectedIssue, let key = selectedKey else { return }
        if !presentTransition(issue) {
            pendingState = key
            prioritizeWorkflow(key)
            setNotice("Preparing states for \(key)…")
        }
    }

    @discardableResult
    private func presentTransition(_ issue: JSONObject) -> Bool {
        guard let connection, let key = issue["key"] as? String, !editingIssue else { return false }
        do {
            let result = try connection.run("transition_options", workflowIssue(issue))
            guard let options = result as? [JSONObject] else { return false }
            pendingState = nil
            if options.isEmpty {
                setNotice("Jira has no available transitions for \(key).")
            } else {
                if notice.stringValue.hasPrefix("Preparing states") { setNotice("\(visibleIssues.count) issues") }
                chooseTransition(options, key: key)
            }
            return true
        } catch {
            pendingState = nil
            showError(error)
            return true
        }
    }

    private func chooseTransition(_ transitions: [JSONObject], key: String) {
        let picker = NSPopUpButton()
        picker.menu?.autoenablesItems = false
        for option in transitions {
            let state = option["status"] as? String ?? "State"
            let name = option["name"] as? String ?? state
            picker.menu?.addItem(NSMenuItem(title: state == name ? state : "\(state) · \(name)", action: nil, keyEquivalent: ""))
        }
        picker.selectItem(at: 0)
        guard showForm("Change State for \(key)", button: "Continue", fields: [("Move to", picker)]),
              transitions.indices.contains(picker.indexOfSelectedItem) else { return }
        let selection = transitions[picker.indexOfSelectedItem]
        guard let id = selection["id"] as? String else { return }
        let required = selection["required"] as? [JSONObject] ?? []
        if required.contains(where: { $0["kind"] as? String == "unsupported" }) {
            showError(JiraError("This transition requires fields you can enter with Open in Jira."))
            return
        }
        var entries: [(String, NSControl)] = []
        // A workflow validator can require the Changelog, so offer it whenever Jira shows it.
        let changelogField = selection["changelog"] as? Bool == true ? multilineInput(changelog ?? "") : nil
        for field in required {
            let name = field["label"] as? String ?? "Required field"
            if field["kind"] as? String == "choice" {
                let menu = NSPopUpButton()
                menu.menu?.autoenablesItems = false
                for option in field["options"] as? [JSONObject] ?? [] {
                    menu.menu?.addItem(NSMenuItem(title: option["label"] as? String ?? "", action: nil, keyEquivalent: ""))
                }
                menu.selectItem(at: 0)
                entries.append((name, menu))
            } else {
                entries.append((name, input("")))
            }
        }
        if let changelogField { entries.append(("Changelog", changelogField)) }
        let state = selection["status"] as? String ?? "the new state"
        let formTitle = required.isEmpty ? "Move \(key) to \(state)" : "Required Transition Fields"
        if !entries.isEmpty && !showForm(formTitle, button: "Move Issue", fields: entries) { return }
        var values: JSONObject = [:]
        for (index, field) in required.enumerated() {
            guard let key = field["key"] as? String, let kind = field["kind"] as? String else { continue }
            let control = entries[index].1
            if let picker = control as? NSPopUpButton, let options = field["options"] as? [JSONObject],
               options.indices.contains(picker.indexOfSelectedItem), let value = options[picker.indexOfSelectedItem]["value"] {
                values[key] = ["kind": kind, "value": value]
            } else {
                values[key] = ["kind": kind, "value": control.stringValue]
            }
        }
        var args: JSONObject = ["key": key, "id": id, "fields": values]
        if let text = changelogField?.stringValue, changed(text, from: changelog) { args["changelog"] = text }
        mutate("transition", args, message: "Issue moved.")
    }

    /// Whether edited text differs from a field's known value. An unknown value counts
    /// as empty, so a field that was never loaded is not cleared by accident.
    private func changed(_ text: String, from current: String?) -> Bool {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
            != (current ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    @objc private func editChangelog() {
        guard let key = selectedKey, !editingIssue, let current = changelog else { return }
        let note = changelogFormatted ? "Saving replaces the Jira formatting of this changelog with plain text." : ""
        guard let text = composeComment(title: "Changelog for \(key)", button: "Save", note: note,
                                        text: current, mentions: false),
              changed(text, from: current) else { return }
        editingIssue = true
        updateActions()
        setNotice("Saving to Jira…")
        request("changelog", ["key": key, "text": text]) { [weak self] result in
            guard let self else { return }
            self.editingIssue = false
            self.updateActions()
            switch result {
            case .success:
                self.setNotice("Changelog saved.")
                if self.selectedKey == key { self.loadDetail(keepingPosition: true) }
            case .failure(let error):
                self.setNotice(error.localizedDescription)
                self.showError(error)
            }
        }
    }

    private func mutate(_ operation: String, _ args: JSONObject, message: String, refreshBoard: Bool = true) {
        pendingState = nil
        editingIssue = true
        updateActions()
        setNotice("Saving to Jira…")
        request(operation, args) { [weak self] result in
            guard let self else { return }
            self.editingIssue = false
            self.updateActions()
            switch result {
            case .success:
                self.setNotice(message)
                if operation == "worklog" { self.refreshToday() }
                if refreshBoard { self.loadIssues() }
            case .failure(let error):
                self.setNotice(error.localizedDescription)
                if operation == "transition" { self.loadIssues() }
                self.showError(error)
            }
        }
    }

    /// A text field that wraps over several lines. Option-Return starts a new line.
    private func multilineInput(_ text: String) -> NSTextField {
        let field = input(text)
        field.usesSingleLineMode = false
        field.cell?.wraps = true
        field.cell?.isScrollable = false
        field.heightAnchor.constraint(equalToConstant: 56).isActive = true
        return field
    }

    private func input(_ text: String, placeholder: String = "") -> NSTextField {
        let field = NSTextField(string: text)
        field.placeholderString = placeholder
        return field
    }

    private func showForm(_ title: String, button: String, fields: [(String, NSControl)]) -> Bool {
        let alert = NSAlert()
        alert.messageText = title
        alert.addButton(withTitle: button)
        alert.addButton(withTitle: "Cancel")
        let labels = fields.map { name, field -> [NSView] in
            field.setAccessibilityLabel(name)
            return [NSTextField(labelWithString: name), field]
        }
        let grid = NSGridView(views: labels)
        grid.columnSpacing = 12
        grid.rowSpacing = 8
        grid.column(at: 0).xPlacement = .trailing
        grid.column(at: 1).xPlacement = .fill
        grid.column(at: 1).width = 265
        grid.setFrameSize(grid.fittingSize)
        alert.accessoryView = grid
        alert.window.initialFirstResponder = fields.first?.1
        return alert.runModal() == .alertFirstButtonReturn
    }

    private func setNotice(_ text: String) {
        notice.stringValue = text
        notice.toolTip = text
    }

    private func showError(_ error: Error) {
        let alert = NSAlert()
        alert.messageText = "JiraLight"
        alert.informativeText = error.localizedDescription
        alert.alertStyle = .warning
        alert.runModal()
    }
}

private final class JiraMainWindow: NSWindow, QLPreviewPanelDataSource {
    var closeIssue: (() -> Bool)?
    /// The files Quick Look lists, in the order they were opened. The window controls the
    /// panel while it is key.
    var previewURLs: [URL] = []
    /// The item the panel selects when it opens.
    var previewIndex = 0

    override func cancelOperation(_ sender: Any?) {
        if closeIssue?() != true { super.cancelOperation(sender) }
    }

    override func acceptsPreviewPanelControl(_ panel: QLPreviewPanel!) -> Bool { !previewURLs.isEmpty }

    override func beginPreviewPanelControl(_ panel: QLPreviewPanel!) {
        panel.dataSource = self
        panel.reloadData()
        panel.currentPreviewItemIndex = min(previewIndex, previewURLs.count - 1)
    }

    override func endPreviewPanelControl(_ panel: QLPreviewPanel!) { panel.dataSource = nil }

    func numberOfPreviewItems(in panel: QLPreviewPanel!) -> Int { previewURLs.count }

    func previewPanel(_ panel: QLPreviewPanel!, previewItemAt index: Int) -> QLPreviewItem! {
        previewURLs.indices.contains(index) ? previewURLs[index] as NSURL : nil
    }
}

private final class IssueSplitView: NSSplitView, NSSplitViewDelegate {
    private var listShare: CGFloat = 0.5
    private var settingFrames = false

    init() {
        super.init(frame: .zero)
        isVertical = true
        dividerStyle = .thin
        delegate = self
    }

    required init?(coder: NSCoder) { nil }

    func setIssuePane(_ pane: NSView, visible: Bool) {
        guard visible != (pane.superview === self) else { return }
        settingFrames = true
        if visible {
            addArrangedSubview(pane)
        } else {
            removeArrangedSubview(pane)
            pane.removeFromSuperview()
        }
        settingFrames = false
        resizePanes()
    }

    // Only the divider and the window size can change the pane widths.
    private var maxListWidth: CGFloat { max(0, floor(bounds.width / 2 - dividerThickness)) }
    private var minListWidth: CGFloat { min(366, maxListWidth) }

    private func constrainedPosition(_ position: CGFloat) -> CGFloat {
        min(max(position, minListWidth), maxListWidth)
    }

    override func minPossiblePositionOfDivider(at dividerIndex: Int) -> CGFloat {
        guard arrangedSubviews.count == 2, dividerIndex == 0 else {
            return super.minPossiblePositionOfDivider(at: dividerIndex)
        }
        return minListWidth
    }

    override func maxPossiblePositionOfDivider(at dividerIndex: Int) -> CGFloat {
        guard arrangedSubviews.count == 2, dividerIndex == 0 else {
            return super.maxPossiblePositionOfDivider(at: dividerIndex)
        }
        return maxListWidth
    }

    override func setPosition(_ position: CGFloat, ofDividerAt dividerIndex: Int) {
        guard arrangedSubviews.count == 2, dividerIndex == 0 else {
            super.setPosition(position, ofDividerAt: dividerIndex)
            return
        }
        guard bounds.width > 0 else { return }
        listShare = (constrainedPosition(position) + dividerThickness) / bounds.width
        resizePanes()
        needsDisplay = true
    }

    private func resizePanes() {
        guard !settingFrames, let list = arrangedSubviews.first else { return }
        settingFrames = true
        defer { settingFrames = false }
        let area = bounds
        guard arrangedSubviews.count == 2 else {
            list.frame = area
            return
        }
        let width = constrainedPosition((area.width * listShare - dividerThickness).rounded())
        list.frame = NSRect(x: area.minX, y: area.minY, width: width, height: area.height)
        let detailsX = width + dividerThickness
        arrangedSubviews[1].frame = NSRect(x: area.minX + detailsX, y: area.minY,
                                          width: max(0, area.width - detailsX), height: area.height)
    }

    func splitView(_ splitView: NSSplitView, resizeSubviewsWithOldSize oldSize: NSSize) {
        resizePanes()
    }

    func splitView(_ splitView: NSSplitView, constrainSplitPosition proposedPosition: CGFloat,
                   ofSubviewAt dividerIndex: Int) -> CGFloat {
        constrainedPosition(proposedPosition)
    }

    func splitViewDidResizeSubviews(_ notification: Notification) {
        guard !settingFrames, arrangedSubviews.count == 2, bounds.width > 0 else { return }
        let width = arrangedSubviews[0].frame.width
        let constrained = constrainedPosition(width)
        listShare = min(0.5, (constrained + dividerThickness) / bounds.width)
        if width != constrained { resizePanes() }
    }
}

private final class TopAlignedView: NSView {
    override var isFlipped: Bool { true }
}

/// A button for one attachment or comment in the issue details.
private final class ItemButton: NSButton {
    var item: JSONObject = [:]
}

/// An inline image that opens the full attachment when clicked.
private final class InlineImageView: NSImageView {
    var open: (() -> Void)? {
        didSet { window?.invalidateCursorRects(for: self) }
    }

    // Handle the click here rather than starting NSImageView's drag tracking.
    override func mouseDown(with event: NSEvent) {
        if open == nil { super.mouseDown(with: event) }
    }

    override func mouseUp(with event: NSEvent) {
        guard let open, bounds.contains(convert(event.locationInWindow, from: nil)) else { return }
        open()
    }

    override func resetCursorRects() {
        if open != nil { addCursorRect(bounds, cursor: .pointingHand) }
    }

    override func accessibilityRole() -> NSAccessibility.Role? { open == nil ? .image : .button }

    override func accessibilityPerformPress() -> Bool {
        open?()
        return open != nil
    }
}

private final class ImageHolder: NSStackView {
    var alt = ""
    weak var stack: NSStackView?
}

private final class DetailTextView: NSTextView, NSTextViewDelegate {
    private let content: NSTextStorage

    init(_ text: NSAttributedString, width: CGFloat, inset: Bool) {
        content = NSTextStorage(attributedString: text)
        let manager = NSLayoutManager()
        content.addLayoutManager(manager)
        let container = NSTextContainer(containerSize: NSSize(width: width, height: .greatestFiniteMagnitude))
        manager.addTextContainer(container)
        super.init(frame: NSRect(x: 0, y: 0, width: width, height: 24), textContainer: container)
        isEditable = false
        isSelectable = true
        isRichText = true
        isVerticallyResizable = false
        isHorizontallyResizable = false
        drawsBackground = inset
        if inset { backgroundColor = .textBackgroundColor }
        textContainerInset = inset ? NSSize(width: 8, height: 7) : .zero
        textContainer?.lineFragmentPadding = 0
        textContainer?.widthTracksTextView = true
        delegate = self
        linkTextAttributes = [.foregroundColor: NSColor.linkColor, .underlineStyle: NSUnderlineStyle.single.rawValue]
        setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        setContentCompressionResistancePriority(.required, for: .vertical)
    }

    required init?(coder: NSCoder) { nil }

    override var intrinsicContentSize: NSSize {
        let inset = textContainerInset
        let width = max(1, bounds.width - inset.width * 2)
        let measured = attributedString().boundingRect(with: NSSize(width: width, height: .greatestFiniteMagnitude),
                                                        options: [.usesLineFragmentOrigin, .usesFontLeading])
        return NSSize(width: NSView.noIntrinsicMetric, height: ceil(measured.height) + inset.height * 2 + 2)
    }

    override func setFrameSize(_ newSize: NSSize) {
        let oldWidth = frame.width
        super.setFrameSize(newSize)
        if abs(oldWidth - newSize.width) > 0.5 { invalidateIntrinsicContentSize() }
    }

    func textView(_ textView: NSTextView, clickedOnLink link: Any, at charIndex: Int) -> Bool {
        guard let url = link as? URL, ["https", "http"].contains(url.scheme?.lowercased() ?? "") else { return true }
        NSWorkspace.shared.open(url)
        return true
    }
}
