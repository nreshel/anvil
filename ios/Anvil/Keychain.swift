import Foundation
import Security

/// Secrets, such as your own search key, in the iPhone's keychain: only
/// Anvil reads them, and they don't leave this device.
enum Keychain {
    private static let service = "Anvil"

    private static func match(_ account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
    }

    static func get(_ account: String) -> String? {
        var query = match(account)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var found: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &found) == errSecSuccess,
              let data = found as? Data else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    /// Keeps `value` for `account`; empty forgets it.
    static func set(_ value: String, for account: String) {
        SecItemDelete(match(account) as CFDictionary)
        let value = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else {
            return
        }
        var add = match(account)
        add[kSecValueData as String] = Data(value.utf8)
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        SecItemAdd(add as CFDictionary, nil)
    }
}
