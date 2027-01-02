import Foundation
import ImpastoHost
import Security

private struct KeyRequest: Decodable, Sendable {
    let key: String
    let service: String?
    let accessGroup: String?
}

private struct SetRequest: Decodable, Sendable {
    let key: String
    let value: String
    let service: String?
    let accessGroup: String?
    let accessible: String
}

private struct ScopeRequest: Decodable, Sendable {
    let service: String?
    let accessGroup: String?
}

private struct MasterKeyRequest: Decodable, Sendable {
    let id: String
    let service: String?
    let accessGroup: String?
    let accessible: String
    let byteLength: Int
}

private struct DeleteMasterKeyRequest: Decodable, Sendable {
    let id: String
    let service: String?
    let accessGroup: String?
}

private enum KeychainFailure: Error {
    case invalidArgument(String)
    case osStatus(OSStatus)
    case platform(String)

    var code: String {
        switch self {
        case .invalidArgument:
            return "invalid-argument"
        case .osStatus(let status):
            switch status {
            case errSecUserCanceled, errSecAuthFailed:
                return "cancelled"
            case errSecParam:
                return "invalid-argument"
            default:
                return "platform"
            }
        case .platform:
            return "platform"
        }
    }

    var message: String {
        switch self {
        case .invalidArgument(let detail), .platform(let detail):
            return detail
        case .osStatus(let status):
            if let description = SecCopyErrorMessageString(status, nil) as String? {
                return "\(description) (OSStatus \(status))"
            }
            return "Keychain operation failed with OSStatus \(status)"
        }
    }
}

@MainActor
public final class ImpastoStoragePlugin: ImpastoPlugin {
    public let identifier = "@impasto/storage"
    private let queue = DispatchQueue(label: "dev.impasto.storage.keychain", qos: .utility)
    private let defaultService = Bundle.main.bundleIdentifier ?? "dev.impasto.storage"

    public static func register(with runtime: ImpastoRuntime) {
        runtime.registerPlugin(Self())
    }

    public func handle(_ request: ImpastoNativeRequest) -> Bool {
        switch request.operation {
        case "\(identifier)/get":
            dispatch(request, KeyRequest.self) { service, payload in
                let value = try Self.readItem(
                    account: payload.key,
                    service: Self.directService(payload.service, defaultService: service),
                    accessGroup: payload.accessGroup
                )
                return .stringOptional(value)
            }
        case "\(identifier)/set":
            dispatch(request, SetRequest.self) { service, payload in
                guard let data = payload.value.data(using: .utf8) else {
                    throw KeychainFailure.invalidArgument("value is not valid UTF-8")
                }
                let attrAccessible = try Self.secAccessible(payload.accessible)
                try Self.writeItem(
                    account: payload.key,
                    data: data,
                    service: Self.directService(payload.service, defaultService: service),
                    accessGroup: payload.accessGroup,
                    accessible: attrAccessible
                )
                return .empty
            }
        case "\(identifier)/remove":
            dispatch(request, KeyRequest.self) { service, payload in
                try Self.deleteItem(
                    account: payload.key,
                    service: Self.directService(payload.service, defaultService: service),
                    accessGroup: payload.accessGroup
                )
                return .empty
            }
        case "\(identifier)/contains":
            dispatch(request, KeyRequest.self) { service, payload in
                let present = try Self.containsItem(
                    account: payload.key,
                    service: Self.directService(payload.service, defaultService: service),
                    accessGroup: payload.accessGroup
                )
                return .bool(present)
            }
        case "\(identifier)/clear":
            dispatch(request, ScopeRequest.self) { service, payload in
                try Self.clearScope(
                    service: Self.directService(payload.service, defaultService: service),
                    accessGroup: payload.accessGroup
                )
                return .empty
            }
        case "\(identifier)/getOrCreateMasterKey":
            dispatch(request, MasterKeyRequest.self) { service, payload in
                guard (16...32).contains(payload.byteLength) else {
                    throw KeychainFailure.invalidArgument(
                        "master key byteLength must be between 16 and 32"
                    )
                }
                let attrAccessible = try Self.secAccessible(payload.accessible)
                let hex = try Self.getOrCreateMasterKey(
                    id: payload.id,
                    v2Service: Self.masterKeyServiceV2(payload.service, defaultService: service),
                    legacyService: Self.legacyMasterKeyService(payload.service, defaultService: service),
                    accessGroup: payload.accessGroup,
                    accessible: attrAccessible,
                    byteLength: payload.byteLength
                )
                return .string(hex)
            }
        case "\(identifier)/deleteMasterKey":
            dispatch(request, DeleteMasterKeyRequest.self) { service, payload in
                try Self.deleteItem(
                    account: payload.id,
                    service: Self.masterKeyServiceV2(payload.service, defaultService: service),
                    accessGroup: payload.accessGroup
                )
                try Self.deleteItem(
                    account: payload.id,
                    service: Self.legacyMasterKeyService(payload.service, defaultService: service),
                    accessGroup: payload.accessGroup
                )
                return .empty
            }
        default:
            return false
        }
        return true
    }

    private enum Reply: Sendable {
        case empty
        case bool(Bool)
        case string(String)
        case stringOptional(String?)
    }

    private func dispatch<T: Decodable & Sendable>(
        _ request: ImpastoNativeRequest,
        _ type: T.Type,
        work: @escaping @Sendable (String, T) throws -> Reply
    ) {
        let payload: T
        do {
            payload = try request.decodeJSON(type)
        } catch {
            request.fail(code: "invalid-argument", message: "Invalid storage request payload")
            return
        }
        let service = defaultService
        queue.async {
            do {
                let reply = try work(service, payload)
                Task { @MainActor in
                    switch reply {
                    case .empty:
                        request.resolve()
                    case .bool(let value):
                        request.resolveJSON(value)
                    case .string(let value):
                        request.resolveJSON(value)
                    case .stringOptional(let value):
                        request.resolveJSON(value)
                    }
                }
            } catch let failure as KeychainFailure {
                let code = failure.code
                let message = failure.message
                Task { @MainActor in
                    request.fail(code: code, message: message)
                }
            } catch {
                let message = error.localizedDescription
                Task { @MainActor in
                    request.fail(code: "platform", message: message)
                }
            }
        }
    }

    private nonisolated static let reservedMasterKeyServiceSuffix = ".mmkv-keys"
    private nonisolated static let reservedMasterKeyServicePrefix = "impasto.mmkv-keys."
    private nonisolated static let masterKeyServiceV2Prefix = "impasto.mmkv-keys.v2."

    private nonisolated static func isReservedMasterKeyService(_ service: String) -> Bool {
        let lower = service.lowercased()
        let trimmedLower = service.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return lower.hasSuffix(reservedMasterKeyServiceSuffix)
            || trimmedLower.hasSuffix(reservedMasterKeyServiceSuffix)
            || lower.hasPrefix(reservedMasterKeyServicePrefix)
            || trimmedLower.hasPrefix(reservedMasterKeyServicePrefix)
    }

    private nonisolated static func baseService(_ requested: String?, defaultService: String) throws -> String {
        guard let requested else { return defaultService }
        let trimmed = requested.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            throw KeychainFailure.invalidArgument("secure storage service cannot be empty")
        }
        return requested
    }

    private nonisolated static func directService(_ requested: String?, defaultService: String) throws -> String {
        let resolved = try baseService(requested, defaultService: defaultService)
        if isReservedMasterKeyService(resolved) {
            throw KeychainFailure.invalidArgument(
                "secure storage service cannot use reserved master-key namespace (.mmkv-keys or impasto.mmkv-keys.*)"
            )
        }
        return resolved
    }

    private nonisolated static func masterKeyServiceV2(_ requested: String?, defaultService: String) throws -> String {
        let base = try baseService(requested, defaultService: defaultService)
        return "\(masterKeyServiceV2Prefix)\(base)"
    }

    private nonisolated static func legacyMasterKeyService(_ requested: String?, defaultService: String) throws -> String {
        let base = try baseService(requested, defaultService: defaultService)
        return "\(base)\(reservedMasterKeyServiceSuffix)"
    }

    private nonisolated static func secAccessible(_ value: String) throws -> CFString {
        switch value {
        case "after-first-unlock":
            return kSecAttrAccessibleAfterFirstUnlock
        case "when-unlocked":
            return kSecAttrAccessibleWhenUnlocked
        case "when-unlocked-this-device-only":
            return kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        case "after-first-unlock-this-device-only":
            return kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        case "when-passcode-set-this-device-only":
            return kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly
        default:
            throw KeychainFailure.invalidArgument("unsupported secure accessibility '\(value)'")
        }
    }

    private nonisolated static func baseQuery(service: String, accessGroup: String?) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
        ]
        if let accessGroup {
            query[kSecAttrAccessGroup as String] = accessGroup
        }
        return query
    }

    private nonisolated static func readData(
        account: String,
        service: String,
        accessGroup: String?
    ) throws -> Data? {
        guard !account.isEmpty else {
            throw KeychainFailure.invalidArgument("secure storage key cannot be empty")
        }
        var query = baseQuery(service: service, accessGroup: accessGroup)
        query[kSecAttrAccount as String] = account
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        query[kSecReturnData as String] = kCFBooleanTrue

        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return nil
        }
        guard status == errSecSuccess else {
            throw KeychainFailure.osStatus(status)
        }
        guard let data = result as? Data else {
            throw KeychainFailure.platform("Keychain item returned unexpected payload")
        }
        return data
    }

    private nonisolated static func readItem(
        account: String,
        service: String,
        accessGroup: String?
    ) throws -> String? {
        guard let data = try readData(account: account, service: service, accessGroup: accessGroup) else {
            return nil
        }
        guard let value = String(data: data, encoding: .utf8) else {
            throw KeychainFailure.platform("Keychain item is not valid UTF-8")
        }
        return value
    }

    private nonisolated static func writeItem(
        account: String,
        data: Data,
        service: String,
        accessGroup: String?,
        accessible: CFString
    ) throws {
        guard !account.isEmpty else {
            throw KeychainFailure.invalidArgument("secure storage key cannot be empty")
        }
        var addQuery = baseQuery(service: service, accessGroup: accessGroup)
        addQuery[kSecAttrAccount as String] = account
        addQuery[kSecValueData as String] = data
        addQuery[kSecAttrAccessible as String] = accessible

        let status = SecItemAdd(addQuery as CFDictionary, nil)
        if status == errSecDuplicateItem {
            var matchQuery = baseQuery(service: service, accessGroup: accessGroup)
            matchQuery[kSecAttrAccount as String] = account
            let attributesToUpdate: [String: Any] = [
                kSecValueData as String: data,
                kSecAttrAccessible as String: accessible,
            ]
            let updateStatus = SecItemUpdate(matchQuery as CFDictionary, attributesToUpdate as CFDictionary)
            guard updateStatus == errSecSuccess else {
                throw KeychainFailure.osStatus(updateStatus)
            }
            return
        }
        guard status == errSecSuccess else {
            throw KeychainFailure.osStatus(status)
        }
    }

    private nonisolated static func containsItem(
        account: String,
        service: String,
        accessGroup: String?
    ) throws -> Bool {
        guard !account.isEmpty else {
            throw KeychainFailure.invalidArgument("secure storage key cannot be empty")
        }
        var query = baseQuery(service: service, accessGroup: accessGroup)
        query[kSecAttrAccount as String] = account
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        let status = SecItemCopyMatching(query as CFDictionary, nil)
        if status == errSecItemNotFound {
            return false
        }
        guard status == errSecSuccess else {
            throw KeychainFailure.osStatus(status)
        }
        return true
    }

    private nonisolated static func deleteItem(
        account: String,
        service: String,
        accessGroup: String?
    ) throws {
        guard !account.isEmpty else {
            throw KeychainFailure.invalidArgument("secure storage key cannot be empty")
        }
        var query = baseQuery(service: service, accessGroup: accessGroup)
        query[kSecAttrAccount as String] = account
        let status = SecItemDelete(query as CFDictionary)
        if status == errSecItemNotFound || status == errSecSuccess {
            return
        }
        throw KeychainFailure.osStatus(status)
    }

    private nonisolated static func clearScope(service: String, accessGroup: String?) throws {
        let query = baseQuery(service: service, accessGroup: accessGroup)
        let status = SecItemDelete(query as CFDictionary)
        if status == errSecItemNotFound || status == errSecSuccess {
            return
        }
        throw KeychainFailure.osStatus(status)
    }

    private nonisolated static func getOrCreateMasterKey(
        id: String,
        v2Service: String,
        legacyService: String,
        accessGroup: String?,
        accessible: CFString,
        byteLength: Int
    ) throws -> String {
        if let existing = try readItem(account: id, service: v2Service, accessGroup: accessGroup),
           existing.count == byteLength * 2
        {
            return existing
        }
        // Preserve compatibility with legacy `<base>.mmkv-keys` entries without relocating/deleting them.
        if let legacy = try readItem(account: id, service: legacyService, accessGroup: accessGroup),
           legacy.count == byteLength * 2
        {
            return legacy
        }

        var raw = Data(count: byteLength)
        defer { raw.resetBytes(in: 0..<raw.count) }
        let randomStatus = raw.withUnsafeMutableBytes { buf -> OSStatus in
            guard let base = buf.baseAddress else { return errSecAllocate }
            return SecRandomCopyBytes(kSecRandomDefault, byteLength, base)
        }
        guard randomStatus == errSecSuccess else {
            throw KeychainFailure.osStatus(randomStatus)
        }
        let hex = raw.map { String(format: "%02x", $0) }.joined()
        guard let data = hex.data(using: .utf8) else {
            throw KeychainFailure.platform("failed to encode generated master key")
        }

        var addQuery = baseQuery(service: v2Service, accessGroup: accessGroup)
        addQuery[kSecAttrAccount as String] = id
        addQuery[kSecValueData as String] = data
        addQuery[kSecAttrAccessible as String] = accessible

        let status = SecItemAdd(addQuery as CFDictionary, nil)
        if status == errSecDuplicateItem {
            if let raced = try readItem(account: id, service: v2Service, accessGroup: accessGroup),
               raced.count == byteLength * 2
            {
                return raced
            }
            throw KeychainFailure.osStatus(status)
        }
        guard status == errSecSuccess else {
            throw KeychainFailure.osStatus(status)
        }
        return hex
    }
}
