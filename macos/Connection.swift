import Foundation
import Security

typealias JSONObject = [String: Any]

struct SprintFilters: Codable {
    var sprint: UInt64?
    var assignee: String?
    var assigneeName: String?
}

struct ConnectionSettings {
    var site: String
    var email: String
    var board: String
    var cloudID: String

    init(site: String = "", email: String = "", board: String = "", cloudID: String = "") {
        self.site = site.trimmingCharacters(in: .whitespacesAndNewlines)
        self.email = email.trimmingCharacters(in: .whitespacesAndNewlines)
        self.board = board.trimmingCharacters(in: .whitespacesAndNewlines)
        self.cloudID = cloudID.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static var saved: Self {
        let defaults = UserDefaults.standard
        return Self(site: defaults.string(forKey: "site") ?? "",
                    email: defaults.string(forKey: "email") ?? "",
                    board: defaults.string(forKey: "board") ?? "",
                    cloudID: defaults.string(forKey: "cloud-id") ?? "")
    }

    func save() {
        let defaults = UserDefaults.standard
        defaults.set(site, forKey: "site")
        defaults.set(email, forKey: "email")
        defaults.set(board, forKey: "board")
        defaults.set(cloudID, forKey: "cloud-id")
    }

    private var filterKey: String {
        let host = URL(string: site)?.host?.lowercased() ?? site.lowercased()
        return "sprint-filters/\(host)/\(email.lowercased())/\(UInt64(board) ?? 0)"
    }

    var filters: SprintFilters {
        get {
            guard let data = UserDefaults.standard.data(forKey: filterKey),
                  let value = try? JSONDecoder().decode(SprintFilters.self, from: data) else {
                return SprintFilters()
            }
            return value
        }
        nonmutating set {
            if let data = try? JSONEncoder().encode(newValue) {
                UserDefaults.standard.set(data, forKey: filterKey)
            }
        }
    }

    private var keychainItem: JSONObject {
        let siteID = URL(string: site)?.host?.lowercased() ?? site.lowercased()
        return [kSecClass as String: kSecClassGenericPassword,
                kSecAttrService as String: "JiraLight",
                kSecAttrAccount as String: "\(siteID)/\(email.lowercased())/\(cloudID.lowercased())"]
    }

    func token() -> String? {
        var query = keychainItem
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess,
              let data = item as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    func saveToken(_ token: String) throws {
        let data = Data(token.utf8)
        let attributes = [kSecValueData as String: data]
        var status = SecItemUpdate(keychainItem as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            var item = keychainItem
            item[kSecValueData as String] = data
            status = SecItemAdd(item as CFDictionary, nil)
        }
        guard status == errSecSuccess else {
            let description = SecCopyErrorMessageString(status, nil) as String? ?? "OSStatus \(status)"
            throw JiraError("Could not save your API token in Keychain. \(description)")
        }
    }
}

struct JiraError: LocalizedError {
    var errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

final class JiraConnection: @unchecked Sendable {
    private let handle: OpaquePointer

    init(settings: ConnectionSettings, token: String) throws {
        guard let board = UInt64(settings.board), board > 0 else {
            throw JiraError("Enter the numeric board ID from the Jira board URL.")
        }
        let payload = try Self.encode(["site": settings.site, "email": settings.email,
                                       "board": board, "token": token, "cloud_id": settings.cloudID])
        var error: UnsafeMutablePointer<CChar>?
        guard let client = payload.withCString({ jira_session_new($0, &error) }) else {
            let message = error.map { String(cString: $0) } ?? "Could not configure Jira."
            if let error { jira_string_free(error) }
            throw JiraError(message)
        }
        handle = client
    }

    deinit { jira_session_free(handle) }

    func run(_ command: String, _ arguments: JSONObject = [:]) throws -> Any {
        let request = try Self.encode(arguments)
        let response = command.withCString { name in
            request.withCString { args in jira_session_call(handle, name, args) }
        }
        guard let response else { throw JiraError("Could not read the Jira response.") }
        defer { jira_string_free(response) }
        let data = Data(bytes: response, count: strlen(response))
        guard let result = try JSONSerialization.jsonObject(with: data) as? JSONObject else {
            throw JiraError("Could not read the Jira response.")
        }
        if let error = result["error"] as? String { throw JiraError(error) }
        return result["value"] ?? NSNull()
    }

    private static func encode(_ json: JSONObject) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: json), as: UTF8.self)
    }
}
