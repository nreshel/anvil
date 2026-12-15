import XCTest
@testable import Anvil

/// Calls into the Rust library the way the app does, on the simulator.
final class AnvilTests: XCTestCase {
    private func folder() throws -> URL {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder
    }

    func testAnIPhoneIsOfferedModelsThatFit() throws {
        let iphone = DeviceInfo(
            name: "iPhone", chip: "iPhone17,1", ram: 8 << 30, available: 6 << 30,
            disk: 64 << 30, memorySpeed: 60e9
        )
        let found = try recommend(device: iphone, folder: try folder().path, list: nil, purpose: .chat)
        let best = try XCTUnwrap(found.models.first)
        XCTAssertNil(best.problem)
        XCTAssertFalse(best.files.isEmpty)
        XCTAssertLessThanOrEqual(best.settings.context, 32768)
        XCTAssertFalse(found.listDate.isEmpty)
    }

    func testThisDeviceIsMeasured() throws {
        let device = Device.info(folder: try folder())
        XCTAssertGreaterThan(device.ram, 0)
        XCTAssertGreaterThan(device.available, 0)
    }

    func testABrokenListIsRefused() {
        XCTAssertThrowsError(try checkList(list: Data("<html>".utf8)))
    }

    func testAMissingModelSaysWhy() {
        XCTAssertThrowsError(try Model.load(path: "/nowhere/model.gguf", settings: LoadSettings(context: 4096, cacheBits: 8))) { error in
            XCTAssertFalse(message(error).isEmpty)
        }
    }

    /// With a real model: CI downloads SmolLM2 135M and passes its path as
    /// TEST_RUNNER_ANVIL_TEST_MODEL.
    func testAModelReplies() throws {
        guard let path = ProcessInfo.processInfo.environment["ANVIL_TEST_MODEL"] else {
            throw XCTSkip("Set ANVIL_TEST_MODEL to a small GGUF model")
        }
        let model = try Model.load(path: path, settings: LoadSettings(context: 2048, cacheBits: 8))
        XCTAssertEqual(model.details().context, 2048)
        final class Heard: ReplyListener, @unchecked Sendable {
            var said = ""
            func text(piece: String) { said += piece }
            func thinking(piece: String) {}
        }
        let heard = Heard()
        let reply = try model.reply(
            conversation: [ChatMessage(role: .user, text: "What is the capital of France?")],
            options: ReplyOptions(maxTokens: 32, temperature: 0),
            listener: heard,
            stop: Stop()
        )
        XCTAssertFalse(reply.text.isEmpty)
        XCTAssertEqual(heard.said, reply.text)
        print("Reply on the simulator: \(reply.text)")
        print("\(reply.promptTokens ?? 0) tokens read, the first token after "
            + "\(reply.secondsToFirstToken ?? 0) s, \(reply.tokensPerSecond ?? 0) tokens/s")
    }
}
