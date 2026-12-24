import Foundation
import os

/// What Anvil's tuner needs to know about this iPhone or iPad. None of it
/// leaves the device.
enum Device {
    /// Such as "iPhone17,1". The simulator's is the one it imitates.
    static var machine: String {
        if let simulated = ProcessInfo.processInfo.environment["SIMULATOR_MODEL_IDENTIFIER"] {
            return simulated
        }
        var info = utsname()
        uname(&info)
        return withUnsafeBytes(of: &info.machine) { bytes in
            String(decoding: bytes.prefix { $0 != 0 }, as: UTF8.self)
        }
    }

    /// What the system still lets this app take. The system ends an app that
    /// takes more, however many others are closed.
    static var available: UInt64 {
        let available = UInt64(os_proc_available_memory())
        #if targetEnvironment(simulator)
        // The simulator sets no limit, and says 0.
        if available == 0 {
            return ProcessInfo.processInfo.physicalMemory / 2
        }
        #endif
        return available
    }

    /// This app's version and build. Its llama.cpp comes with it, so a model
    /// that failed its check may pass after an update.
    static var engine: String {
        let info = Bundle.main.infoDictionary
        let version = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        return "Anvil \(version) (\(build))"
    }

    /// How warm it is: iOS slows a hot device down.
    static var heat: String {
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: "cool"
        case .fair: "warm"
        case .serious: "hot"
        case .critical: "very hot"
        @unknown default: "unknown"
        }
    }

    /// Why a reply should cost less now, if it should: iOS slows a hot device
    /// down, and Low Power Mode slows every one.
    static var strained: String? {
        let name = String(machine.prefix { $0.isLetter })
        let device = name.isEmpty ? "iPhone" : name
        if [.serious, .critical].contains(ProcessInfo.processInfo.thermalState) {
            return "this \(device) is hot"
        }
        if ProcessInfo.processInfo.isLowPowerModeEnabled {
            return "Low Power Mode is on"
        }
        return nil
    }

    static func info(folder: URL) -> DeviceInfo {
        let keys: Set<URLResourceKey> = [.volumeAvailableCapacityForImportantUsageKey]
        let free = try? folder.resourceValues(forKeys: keys).volumeAvailableCapacityForImportantUsage
        let available = Self.available
        return DeviceInfo(
            // "iPhone", "iPad".
            name: String(machine.prefix { $0.isLetter }),
            chip: machine,
            ram: ProcessInfo.processInfo.physicalMemory,
            available: available,
            disk: UInt64(max(free ?? 0, 0)),
            memorySpeed: memorySpeed(available: available),
            engine: engine
        )
    }

    /// How fast it reads its memory: measured once, in a twentieth of a second
    /// and with half a GiB for that time. Without the room, the tuner assumes.
    private static func memorySpeed(available: UInt64) -> Double? {
        let key = "memorySpeed-\(machine)"
        let saved = UserDefaults.standard.double(forKey: key)
        if saved > 0 {
            return saved
        }
        guard available > 3 << 30 else {
            return nil
        }
        let measured = measureMemorySpeed()
        UserDefaults.standard.set(measured, forKey: key)
        return measured
    }
}

extension UInt64 {
    /// "4.2 GB".
    var bytes: String {
        ByteCountFormatter.string(fromByteCount: Int64(clamping: self), countStyle: .memory)
    }
}
