import AppKit
import Combine

@MainActor
final class MenuModel: ObservableObject {
    enum Connection: Equatable {
        case connecting, live, retrying(String, Int), unavailable(String)
    }

    @Published private(set) var connection = Connection.connecting
    @Published private(set) var stacks: [StackRow] = []
    @Published private(set) var pendingRestart: ProcessTarget?
    @Published private(set) var working = false
    @Published private(set) var message: String?
    @Published private(set) var restartSupported = true

    let demo: Bool
    private let pool = ChildPool()
    private var listener: Task<Void, Never>?
    private var operation: Task<Void, Never>?
    private var client: CLIClient?

    init(demo: Bool) { self.demo = demo }

    func connect() {
        if demo {
            do {
                stacks = try Snapshot.demo().stacks
                connection = .live
            } catch {
                connection = .unavailable("Couldn't load the demo fixture: \(error.localizedDescription)")
            }
            return
        }
        guard listener == nil else { return }
        connection = .connecting
        restartSupported = true
        listener = Task { [weak self, pool] in
            defer { self?.listener = nil }
            var delay = 1
            while !Task.isCancelled {
                do {
                    let executable = try CLIClient.locate(in: ProcessInfo.processInfo.environment)
                    let client = CLIClient(executable: executable, pool: pool)
                    self?.client = client
                    for try await snapshot in client.snapshots() {
                        guard !Task.isCancelled else { return }
                        self?.stacks = snapshot.stacks
                        if self?.connection != .live { self?.connection = .live }
                        delay = 1
                    }
                    return
                } catch is CancellationError {
                    return
                } catch {
                    guard !Task.isCancelled else { return }
                    self?.client = nil
                    self?.pendingRestart = nil
                    if let problem = error as? CLIProblem, !problem.retryable {
                        self?.connection = .unavailable(problem.localizedDescription)
                        return
                    }
                    self?.connection = .retrying(error.localizedDescription, delay)
                    do { try await Task.sleep(for: .seconds(delay)) } catch { return }
                    delay = min(delay * 2, 15)
                }
            }
        }
    }

    func eligible(_ action: ProcessAction, _ target: ProcessTarget) -> Bool {
        !working && (action != .restart || restartSupported) &&
            action.isCurrent(target, in: stacks, connected: connection == .live)
    }

    func request(_ action: ProcessAction, _ target: ProcessTarget) {
        guard eligible(action, target), pendingRestart == nil else { return }
        if action == .restart {
            message = nil
            pendingRestart = target
        } else {
            perform(action, target)
        }
    }

    func cancelRestart() { pendingRestart = nil }

    func confirmRestart() {
        guard let pendingRestart else { return }
        self.pendingRestart = nil
        guard eligible(.restart, pendingRestart) else {
            message = "The stack or process changed. Review the latest snapshot and choose Restart again."
            return
        }
        perform(.restart, pendingRestart)
    }

    private func perform(_ action: ProcessAction, _ target: ProcessTarget) {
        message = nil
        if demo {
            if action == .restart, let stack = stacks.firstIndex(where: { $0.id == target.stackID }),
               let process = stacks[stack].processes.firstIndex(where: { $0.name == target.name }) {
                stacks[stack].processes[process].phase = "ready"
                let processes = stacks[stack].processes
                let ready = processes.count(where: { $0.phase == "ready" })
                stacks[stack].state = "\(ready)/\(processes.count) ready"
            }
            switch action {
            case .restart: message = "Demo: restarted \(target.name) in \(target.stackID)."
            case .copyLogs: message = "Demo: no clipboard changes."
            case .open: message = "Demo: no browser opened."
            }
            return
        }

        if case .open(let port) = action, let url = port.url {
            if !NSWorkspace.shared.open(url) { message = "Couldn't open \(url.absoluteString) in the default browser." }
            return
        }
        guard let client else { return }
        working = true
        operation = Task { [weak self] in
            guard let self else { return }
            defer { self.working = false; self.operation = nil }
            do {
                switch action {
                case .restart:
                    _ = try await client.command(target.restartArguments, limit: 32 * 1024)
                    try Task.checkCancellation()
                    message = "Restart requested for \(target.name) in \(target.stackID)."
                case .copyLogs:
                    let data = try await client.command(target.logArguments, limit: 512 * 1024)
                    try Task.checkCancellation()
                    guard action.isCurrent(target, in: stacks, connected: connection == .live) else {
                        message = "The stack or process changed while reading logs. Choose Copy Logs again."
                        return
                    }
                    guard let logs = String(data: data, encoding: .utf8), !logs.isEmpty else {
                        message = data.isEmpty ? "No recent logs for \(target.name)." : "devdeck returned logs that aren't UTF-8."
                        return
                    }
                    let clipboard = NSPasteboard.general
                    clipboard.clearContents()
                    message = clipboard.setString(logs, forType: .string)
                        ? "Copied recent logs for \(target.name)." : "Couldn't write to the clipboard."
                case .open:
                    break // Handled above without starting a CLI child.
                }
            } catch is CancellationError {
                return
            } catch {
                let problem = error as? CLIProblem
                if problem == .unsupportedCommand("stack-action") { restartSupported = false }
                if action == .restart && problem == .timedOut {
                    message = "Restart timed out and may have reached \(target.name). Check its state before retrying."
                } else {
                    message = "\(action.title): \(error.localizedDescription)"
                }
            }
        }
    }

    func shutdown() {
        listener?.cancel()
        operation?.cancel()
        pool.close()
    }
}
