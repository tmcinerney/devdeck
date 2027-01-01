import Darwin
import Foundation

enum CLIProblem: LocalizedError, Equatable {
    case missingBinary
    case invalidBinary(String)
    case launch(String)
    case read(String)
    case timedOut
    case tooMuchOutput
    case unsupportedCommand(String)
    case unsupportedVersion(Int)
    case invalidSnapshot
    case ended
    case failed(Int32, String)

    var retryable: Bool {
        switch self {
        case .read, .timedOut, .invalidSnapshot, .ended, .failed: true
        default: false
        }
    }

    var errorDescription: String? {
        switch self {
        case .missingBinary:
            "devdeck wasn't found on PATH. Relaunch with DEVDECK_BIN set to its absolute path."
        case .invalidBinary(let path):
            "DEVDECK_BIN is not an absolute executable path: \(path). Correct it and relaunch."
        case .launch(let detail):
            "Couldn't launch devdeck: \(detail). Check the executable and try again."
        case .read(let detail):
            "Couldn't read devdeck output: \(detail)."
        case .timedOut:
            "devdeck didn't respond in time. Check that `devdeck ls --all --json` responds in a terminal."
        case .tooMuchOutput:
            "devdeck output exceeded the size limit. Check for an unusually large snapshot or log line."
        case .unsupportedCommand(let command):
            "This devdeck doesn't support `\(command)`. Point DEVDECK_BIN at a newer devdeck and relaunch."
        case .unsupportedVersion(let version):
            "devdeck sent stream version \(version); this companion needs version 1. Use a compatible build."
        case .invalidSnapshot:
            "devdeck sent an invalid snapshot. Check that `devdeck stream --json` emits version 1 snapshots."
        case .ended:
            "devdeck stopped streaming."
        case .failed(let status, let detail):
            detail.isEmpty ? "devdeck exited with status \(status)." : "devdeck exited with status \(status): \(detail)"
        }
    }
}

struct SnapshotFramer {
    static let limit = 4 * 1024 * 1024
    private var pending = Data()
    var isPartial: Bool { !pending.isEmpty }

    mutating func feed(_ chunk: Data, emit: (Snapshot) -> Void) throws {
        var cursor = chunk.startIndex
        while cursor < chunk.endIndex {
            let newline = chunk[cursor...].firstIndex(of: 0x0A)
            let end = newline ?? chunk.endIndex
            guard end - cursor <= Self.limit - pending.count else { throw CLIProblem.tooMuchOutput }
            pending.append(chunk[cursor..<end])
            guard let newline else { return }
            let snapshot = try Snapshot.decode(pending)
            pending.removeAll(keepingCapacity: true)
            emit(snapshot)
            cursor = chunk.index(after: newline)
        }
    }
}

final class Cancellation: @unchecked Sendable {
    private let lock = NSLock()
    private var cancelled = false

    var isCancelled: Bool { lock.withLock { cancelled } }
    func cancel() { lock.withLock { cancelled = true } }
}

/// Owns only child CLI invocations. Closing rejects new work and waits for all launched children to be reaped.
final class ChildPool: @unchecked Sendable {
    private let queue = DispatchQueue(label: "devdeck.commands", qos: .utility, attributes: .concurrent)
    private let group = DispatchGroup()
    private let lock = NSLock()
    private var closing = false

    var isClosing: Bool { lock.withLock { closing } }

    func schedule(_ work: @escaping @Sendable () -> Void) -> Bool {
        lock.withLock {
            guard !closing else { return false }
            queue.async(group: group, execute: work)
            return true
        }
    }

    func close() {
        lock.withLock { closing = true }
        // Workers can reap their children without running the UI or resuming a caller.
        group.wait()
    }
}

struct ChildExit: Sendable {
    let status: Int32
    let stderr: Data

    func requireSuccess(_ subcommand: String) throws {
        guard status != 0 else { return }
        let text = String(decoding: stderr, as: UTF8.self)
        if text.contains("unrecognized subcommand '\(subcommand)'") {
            throw CLIProblem.unsupportedCommand(subcommand)
        }
        let detail = String(text.split(whereSeparator: \.isNewline).first?.prefix(500) ?? "")
        throw CLIProblem.failed(status, detail)
    }
}

private struct RunningChild {
    private(set) var pid: pid_t?
    private(set) var status: Int32 = 0

    init(pid: pid_t) { self.pid = pid }

    mutating func reap(blocking: Bool = false) throws {
        guard let pid else { return }
        var bits: Int32 = 0
        var result: pid_t
        repeat { result = waitpid(pid, &bits, blocking ? 0 : WNOHANG) } while result < 0 && errno == EINTR
        if result == 0 { return }
        // After waitpid finishes, this PID can no longer be used to signal the child.
        self.pid = nil
        if result < 0 { throw CLIProblem.read(String(cString: strerror(errno))) }
        let signal = bits & 0x7F
        status = signal == 0 ? (bits >> 8) & 0xFF : 128 + signal
    }

    mutating func stop() {
        try? reap()
        guard let pid else { return }
        _ = Darwin.kill(pid, SIGTERM)
        let grace = ContinuousClock.now + .milliseconds(250)
        while self.pid != nil && ContinuousClock.now < grace {
            Thread.sleep(forTimeInterval: 0.01)
            try? reap()
        }
        if let remaining = self.pid { _ = Darwin.kill(remaining, SIGKILL) }
        try? reap(blocking: true)
    }
}

struct CLIChild {
    let executable: URL
    let arguments: [String]

    private func spawn(stdout: Int32, stderr: Int32) throws -> RunningChild {
        func check(_ error: Int32) throws {
            if error != 0 { throw CLIProblem.launch(String(cString: strerror(error))) }
        }
        var actions: posix_spawn_file_actions_t?
        try check(posix_spawn_file_actions_init(&actions))
        defer { posix_spawn_file_actions_destroy(&actions) }
        try check(posix_spawn_file_actions_addopen(&actions, STDIN_FILENO, "/dev/null", O_RDONLY, 0))
        try check(posix_spawn_file_actions_adddup2(&actions, stdout, STDOUT_FILENO))
        try check(posix_spawn_file_actions_adddup2(&actions, stderr, STDERR_FILENO))
        var attributes: posix_spawnattr_t?
        try check(posix_spawnattr_init(&attributes))
        defer { posix_spawnattr_destroy(&attributes) }
        try check(posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT)))

        // Foundation Process normalizes macOS argv through file-system representation.
        // Pass raw UTF-8 so a process name reaches devdeck exactly as reported by the stream.
        let path = executable.path
        let strings = [path] + arguments
        guard !strings.contains(where: { $0.utf8.contains(0) }) else { throw CLIProblem.launch("NUL byte in argv") }
        var argv = strings.map { $0.withCString { strdup($0) } }
        defer { argv.forEach { free($0) } }
        guard !argv.contains(where: { $0 == nil }) else { throw CLIProblem.launch("couldn't allocate argv") }
        argv.append(nil)
        var pid: pid_t = 0
        try check(posix_spawn(&pid, path, &actions, &attributes, &argv, environ))
        return RunningChild(pid: pid)
    }

    /// Both pipes are drained in fixed-size reads. On failure/cancellation, reap the child before returning.
    func run(
        timeout: Duration,
        deadlineApplies: () -> Bool = { true },
        stream: Bool = false,
        cancelled: () -> Bool,
        stdout: (Data) throws -> Void
    ) throws -> ChildExit {
        if cancelled() { throw CancellationError() }
        let output = Pipe()
        let errors = Pipe()
        var child = try spawn(stdout: output.fileHandleForWriting.fileDescriptor, stderr: errors.fileHandleForWriting.fileDescriptor)
        defer {
            child.stop()
            try? output.fileHandleForReading.close()
            try? errors.fileHandleForReading.close()
        }
        try output.fileHandleForWriting.close()
        try errors.fileHandleForWriting.close()

        let deadline = ContinuousClock.now + timeout
        var stderr = Data()
        var fds = [output, errors].map { pollfd(fd: $0.fileHandleForReading.fileDescriptor, events: Int16(POLLIN), revents: 0) }
        var bytes = [UInt8](repeating: 0, count: 16 * 1024)
        var drainDeadline: ContinuousClock.Instant?
        while true {
            if cancelled() { throw CancellationError() }
            let now = ContinuousClock.now
            if deadlineApplies() && now >= deadline { throw CLIProblem.timedOut }
            try child.reap()
            let running = child.pid != nil
            if !running && fds.allSatisfy({ $0.fd < 0 }) { break }
            if !running || (stream && fds[0].fd < 0) {
                // Bound the wait for stderr and exit if the stream can no longer deliver snapshots.
                if drainDeadline == nil { drainDeadline = now + .seconds(1) }
                if let drainDeadline, now >= drainDeadline {
                    throw CLIProblem.read(running ? "devdeck closed its snapshot stream without exiting"
                                                  : "the output pipes stayed open after devdeck exited")
                }
            }
            let count = Darwin.poll(&fds, nfds_t(fds.count), 100)
            if count < 0 {
                if errno == EINTR { continue }
                throw CLIProblem.read(String(cString: strerror(errno)))
            }
            for index in fds.indices where fds[index].revents != 0 {
                let length = Darwin.read(fds[index].fd, &bytes, bytes.count)
                if length == 0 {
                    fds[index].fd = -1
                } else if length < 0 {
                    if errno == EINTR { continue }
                    throw CLIProblem.read(String(cString: strerror(errno)))
                } else if index == 0 {
                    try stdout(Data(bytes.prefix(length)))
                } else if stderr.count < 8192 {
                    stderr.append(contentsOf: bytes.prefix(min(length, 8192 - stderr.count)))
                }
            }
        }
        return ChildExit(status: child.status, stderr: stderr)
    }
}

struct CLIClient: Sendable {
    let executable: URL
    let pool: ChildPool

    static func locate(in environment: [String: String]) throws -> URL {
        let files = FileManager.default
        if let path = environment["DEVDECK_BIN"] {
            guard path.hasPrefix("/"), files.isExecutableFile(atPath: path) else { throw CLIProblem.invalidBinary(path) }
            return URL(fileURLWithPath: path)
        }
        for part in (environment["PATH"] ?? "").split(separator: ":") where part.hasPrefix("/") {
            let url = URL(fileURLWithPath: String(part), isDirectory: true).appendingPathComponent("devdeck")
            if files.isExecutableFile(atPath: url.path) { return url }
        }
        throw CLIProblem.missingBinary
    }

    func snapshots() -> AsyncThrowingStream<Snapshot, Error> {
        AsyncThrowingStream(bufferingPolicy: .bufferingNewest(1)) { stream in
            let cancellation = Cancellation()
            stream.onTermination = { _ in cancellation.cancel() }
            let started = pool.schedule {
                do {
                    var received = false
                    var framing = SnapshotFramer()
                    let child = CLIChild(executable: executable, arguments: ["stream", "--json"])
                    let exit = try child.run(
                        timeout: .seconds(20), deadlineApplies: { !received }, stream: true,
                        cancelled: { pool.isClosing || cancellation.isCancelled }
                    ) { chunk in
                        try framing.feed(chunk) { snapshot in
                            received = true
                            stream.yield(snapshot)
                        }
                    }
                    try exit.requireSuccess("stream")
                    throw framing.isPartial || !received ? CLIProblem.invalidSnapshot : CLIProblem.ended
                } catch {
                    stream.finish(throwing: error)
                }
            }
            if !started { stream.finish(throwing: CancellationError()) }
        }
    }

    func command(_ argv: [String], limit: Int) async throws -> Data {
        let cancellation = Cancellation()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { result in
                let started = pool.schedule {
                    let output = Result {
                        var buffer = Data()
                        let exit = try CLIChild(executable: executable, arguments: argv).run(
                            timeout: .seconds(15), cancelled: { pool.isClosing || cancellation.isCancelled }
                        ) { chunk in
                            guard chunk.count <= limit - buffer.count else { throw CLIProblem.tooMuchOutput }
                            buffer.append(chunk)
                        }
                        try exit.requireSuccess(argv[0])
                        return buffer
                    }
                    result.resume(with: output)
                }
                if !started { result.resume(throwing: CancellationError()) }
            }
        } onCancel: {
            cancellation.cancel()
        }
    }
}
