import Foundation
import Testing
@testable import DevdeckMenu

private let emptyLine = #"{"version":1,"type":"snapshot","stacks":[]}"# + "\n"

@Test func framesCompleteSnapshotsIncludingAnEmptyFirstSnapshotAndSplitUTF8() throws {
    let line = emptyLine + #"{"version":1,"type":"snapshot","stacks":[{"id":"café","state":"0/1 ready","root":"/demo/café","runtime":"/tmp/demo café/processes","pid":42,"live":true,"unresponsive":false,"orphan":false,"processes":[{"name":"-worker","phase":"gave_up","restart_count":4,"ports":[]}]}]}"# + "\n" + emptyLine
    let bytes = Data(line.utf8)
    let split = try #require(bytes.firstIndex(of: 0xC3)) + 1
    var framer = SnapshotFramer()
    var frames: [Snapshot] = []
    try framer.feed(Data(bytes[..<split])) { frames.append($0) }
    #expect(frames.count == 1)
    #expect(framer.isPartial)
    try framer.feed(Data(bytes[split...])) { frames.append($0) }
    #expect(frames.map { $0.stacks.map(\.id) } == [[], ["café"], []])
    #expect(frames[1].stacks.first?.processes.first?.failed == true)
    #expect(!framer.isPartial)
}

@Test func rejectsUnknownVersionsInvalidUTF8AndOversizedLines() throws {
    #expect(throws: CLIProblem.unsupportedVersion(2)) {
        try Snapshot.decode(Data(#"{"version":2,"type":"snapshot","stacks":null}"#.utf8))
    }
    #expect(throws: CLIProblem.invalidSnapshot) {
        try Snapshot.decode(Data(#"{"version":1,"type":"event","stacks":[]}"#.utf8))
    }
    #expect(throws: CLIProblem.invalidSnapshot) {
        try Snapshot.decode(Data([0xFF]))
    }
    var framer = SnapshotFramer()
    try framer.feed(Data(repeating: 0x20, count: SnapshotFramer.limit)) { _ in Issue.record("No newline") }
    #expect(throws: CLIProblem.tooMuchOutput) {
        try framer.feed(Data([0x20])) { _ in Issue.record("Oversized frame") }
    }
}

@Test func restartIsExactAndRejectedForAStaleOrDisconnectedSnapshot() throws {
    let original = #"{"version":1,"type":"snapshot","stacks":[{"id":"shop","state":"0/1 ready","root":"/demo/shop root","runtime":"/tmp/shop runtime","pid":42,"live":true,"unresponsive":false,"orphan":false,"processes":[{"name":"--worker; test","phase":"gave_up","restart_count":4,"ports":[]}]}]}"#
    let stacks = try Snapshot.decode(Data(original.utf8)).stacks
    let stack = try #require(stacks.first)
    let process = try #require(stack.processes.first)
    let target = try #require(stack.target(for: process))
    #expect(target.restartArguments == ["stack-action", "restart", "--root=/demo/shop root", "--runtime=/tmp/shop runtime", "--pid=42", "--", "--worker; test"])
    #expect(target.logArguments == ["logs", "--stack=/tmp/shop runtime", "--tail", "100", "--", "--worker; test"])
    #expect(ProcessAction.restart.isCurrent(target, in: stacks, connected: true))
    #expect(!ProcessAction.restart.isCurrent(target, in: stacks, connected: false))
    let changes = [("\"pid\":42", "\"pid\":43"), ("/tmp/shop runtime", "/tmp/new"),
                   ("/demo/shop root", "/demo/new"), ("--worker; test", "other"),
                   ("gave_up", "not_started"), ("\"unresponsive\":false", "\"unresponsive\":true"),
                   ("\"orphan\":false", "\"orphan\":true")]
    for (old, new) in changes {
        let updated = try Snapshot.decode(Data(original.replacingOccurrences(of: old, with: new).utf8))
        #expect(!ProcessAction.restart.isCurrent(target, in: updated.stacks, connected: true), "Changed \(old)")
    }
}

@Test @MainActor func demoRestartRequiresConfirmationAndDoesNotUseABinary() throws {
    let model = MenuModel(demo: true)
    model.connect()
    let stack = try #require(model.stacks.first)
    let worker = try #require(stack.processes.first { $0.failed })
    let target = try #require(stack.target(for: worker))
    model.request(.restart, target)
    #expect(model.pendingRestart == target)
    #expect(model.stacks.first?.processes.contains(where: \.failed) == true)
    model.cancelRestart()
    model.confirmRestart()
    #expect(model.stacks.first?.processes.contains(where: \.failed) == true)
    model.request(.restart, target)
    model.confirmRestart()
    #expect(model.stacks.first?.processes.contains(where: \.failed) == false)
    #expect(model.message == "Demo: restarted worker in shop-login/api.")

    let server = try #require(stack.processes.first)
    let serverTarget = try #require(stack.target(for: server))
    let port = try #require(server.ports.first)
    #expect(port.url?.absoluteString == "http://localhost:4100")
    model.request(.open(port), serverTarget)
    #expect(model.message == "Demo: no browser opened.")
    model.request(.copyLogs, serverTarget)
    #expect(model.message == "Demo: no clipboard changes.")
}

@Test func diagnosesMissingAndOlderBinariesWithoutAFallback() throws {
    #expect(throws: CLIProblem.missingBinary) { try CLIClient.locate(in: ["PATH": ":."]) }
    #expect(throws: CLIProblem.invalidBinary("relative/devdeck")) {
        try CLIClient.locate(in: ["DEVDECK_BIN": "relative/devdeck", "PATH": "/usr/bin"])
    }
    for command in ["stream", "stack-action"] {
        let failure = ChildExit(status: 2, stderr: Data("error: unrecognized subcommand '\(command)'\n\nUsage: devdeck [COMMAND]\n".utf8))
        #expect(throws: CLIProblem.unsupportedCommand(command)) { try failure.requireSuccess(command) }
    }
}

@Test func childOutputIsBoundedAndArgumentsAreLiteral() async throws {
    let client = CLIClient(executable: URL(fileURLWithPath: "/usr/bin/printf"), pool: ChildPool())
    let literal = "--name; $HOME $(false) é"
    let data = try await client.command(["%s", literal], limit: literal.utf8.count)
    #expect(data == Data(literal.utf8))
    await #expect(throws: CLIProblem.tooMuchOutput) {
        try await client.command(["%s", literal], limit: literal.utf8.count - 1)
    }
}

@Test func childTimeoutAndPoolShutdownDrainWorkAndRejectNewCommands() async throws {
    let sleep = URL(fileURLWithPath: "/bin/sleep")
    let child = CLIChild(executable: sleep, arguments: ["10"])
    let start = ContinuousClock.now
    #expect(throws: CLIProblem.timedOut) {
        try child.run(timeout: .milliseconds(50), cancelled: { false }) { _ in }
    }
    #expect(ContinuousClock.now - start < .seconds(2))

    let pool = ChildPool()
    let client = CLIClient(executable: sleep, pool: pool)
    let active = Task { try await client.command(["10"], limit: 0) }
    pool.close()
    await #expect(throws: CancellationError.self) { try await active.value }
    await #expect(throws: CancellationError.self) { try await client.command(["10"], limit: 0) }
}
