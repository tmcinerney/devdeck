import Foundation

struct Snapshot: Equatable, Sendable {
    let stacks: [StackRow]

    private struct Header: Decodable {
        let version: Int
        let type: String
    }

    private struct Rows: Decodable {
        let stacks: [StackRow]
    }

    static func decode(_ line: Data) throws -> Self {
        let decoder = JSONDecoder()
        do {
            guard String(data: line, encoding: .utf8) != nil else { throw CLIProblem.invalidSnapshot }
            let header = try decoder.decode(Header.self, from: line)
            guard header.version == 1 else { throw CLIProblem.unsupportedVersion(header.version) }
            guard header.type == "snapshot" else { throw CLIProblem.invalidSnapshot }
            let stacks = try decoder.decode(Rows.self, from: line).stacks
            guard Set(stacks.map(\.id)).count == stacks.count,
                  stacks.allSatisfy({ Set($0.processes.map(\.id)).count == $0.processes.count })
            else { throw CLIProblem.invalidSnapshot }
            return Self(stacks: stacks)
        } catch let problem as CLIProblem {
            throw problem
        } catch {
            throw CLIProblem.invalidSnapshot
        }
    }

    static func demo() throws -> Self {
        guard let url = Bundle.module.url(forResource: "demo", withExtension: "jsonl") else {
            throw CocoaError(.fileNoSuchFile)
        }
        return try decode(Data(contentsOf: url))
    }
}

struct StackRow: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    var state: String
    let root: String
    let runtime: String?
    let pid: Int32?
    let live: Bool
    let unresponsive: Bool
    let orphan: Bool
    let profile: String?
    let error: String?
    var processes: [ProcessRow]

    var canRead: Bool {
        live && !unresponsive && pid.map { $0 > 0 } == true && runtime?.hasPrefix("/") == true
    }

    func target(for process: ProcessRow) -> ProcessTarget? {
        guard canRead, let runtime, let pid, !process.name.isEmpty, !process.name.contains("\0") else { return nil }
        return ProcessTarget(stackID: id, root: root, runtime: runtime, pid: pid, name: process.name)
    }
}

struct ProcessRow: Decodable, Equatable, Identifiable, Sendable {
    let name: String
    var phase: String
    let restartCount: UInt64
    let ports: [Port]

    var id: String { name }
    var failed: Bool { phase == "gave_up" }
    var phaseLabel: String { phase.replacingOccurrences(of: "_", with: " ") }

    private enum CodingKeys: String, CodingKey {
        case name, phase, ports
        case restartCount = "restart_count"
    }
}

struct Port: Decodable, Equatable, Sendable {
    let name: String
    let port: UInt16

    var url: URL? { port == 0 ? nil : URL(string: "http://localhost:\(port)") }
}

struct ProcessTarget: Equatable, Sendable {
    let stackID: String
    let root: String
    let runtime: String
    let pid: Int32
    let name: String

    func matches(_ stack: StackRow, _ process: ProcessRow) -> Bool {
        self == stack.target(for: process)
    }

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.pid == rhs.pid && lhs.root.utf8.elementsEqual(rhs.root.utf8) &&
            lhs.runtime.utf8.elementsEqual(rhs.runtime.utf8) && lhs.name.utf8.elementsEqual(rhs.name.utf8) &&
            lhs.stackID.utf8.elementsEqual(rhs.stackID.utf8)
    }

    var restartArguments: [String] {
        ["stack-action", "restart", "--root=\(root)", "--runtime=\(runtime)", "--pid=\(pid)", "--", name]
    }

    var logArguments: [String] {
        ["logs", "--stack=\(runtime)", "--tail", "100", "--", name]
    }
}

enum ProcessAction: Equatable, Sendable {
    case restart, copyLogs, open(Port)

    var title: String {
        switch self {
        case .restart: "Restart"
        case .copyLogs: "Copy Logs"
        case .open: "Open URL"
        }
    }

    func available(for stack: StackRow, process: ProcessRow) -> Bool {
        guard stack.target(for: process) != nil else { return false }
        switch self {
        case .restart:
            return !stack.orphan && stack.root.hasPrefix("/") && process.phase != "not_started"
        case .copyLogs:
            return true
        case .open(let port):
            return process.phase == "ready" && process.ports.contains(port) && port.url != nil
        }
    }

    func isCurrent(_ target: ProcessTarget, in stacks: [StackRow], connected: Bool) -> Bool {
        guard connected, let stack = stacks.first(where: { $0.id == target.stackID }),
              let process = stack.processes.first(where: { $0.name == target.name }) else { return false }
        return target.matches(stack, process) && available(for: stack, process: process)
    }
}
