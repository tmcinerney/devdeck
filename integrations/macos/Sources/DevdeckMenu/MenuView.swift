import SwiftUI

struct MenuView: View {
    @ObservedObject var model: MenuModel
    let quit: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            Divider()
            if model.stacks.isEmpty {
                VStack(spacing: 7) {
                    Image(systemName: "square.stack").font(.title2).accessibilityHidden(true)
                    Text(model.connection == .live ? "No stacks found" : "Waiting for stacks")
                        .font(.headline)
                    Text(model.connection == .live ? "Running and stopped stacks will appear here." : "The first snapshot will appear here.")
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        ForEach(model.stacks) { stack in
                            stackCard(stack)
                        }
                    }
                    .padding(12)
                }
            }
            Divider()
            if let target = model.pendingRestart {
                confirmation(target)
                Divider()
            }
            footer
        }
        .frame(width: 430, height: 552)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack {
                Text("devdeck").font(.title2.bold())
                Spacer()
                if model.demo {
                    Text("DEMO").font(.caption2.monospaced().bold())
                        .padding(.horizontal, 7).padding(.vertical, 3)
                        .background(.quaternary, in: Capsule())
                        .accessibilityLabel("Demo mode")
                }
            }
            switch model.connection {
            case .connecting:
                Label("Connecting to devdeck…", systemImage: "arrow.triangle.2.circlepath")
                    .foregroundStyle(.secondary)
            case .live:
                HStack(spacing: 10) {
                    Text("\(model.stacks.count) stacks")
                        .foregroundStyle(.secondary)
                    let failures = model.stacks.reduce(0) { total, stack in
                        total + stack.processes.count(where: \.failed)
                    }
                    if failures > 0 {
                        Label("\(failures) gave up", systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(.red)
                    }
                }
            case .retrying(let reason, let delay):
                Text("\(reason) Retrying in \(delay)s. Shown stacks may be stale.")
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            case .unavailable(let reason):
                Label(reason, systemImage: "exclamationmark.circle")
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                Button("Retry", action: model.connect)
            }
        }
        .padding(12)
    }

    private func stackCard(_ stack: StackRow) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(stack.id).font(.headline).lineLimit(1).truncationMode(.middle).help(stack.id)
                Spacer(minLength: 0)
                Text(stack.state).font(.caption).foregroundStyle(.secondary).lineLimit(1).help(stack.state)
            }
            if let profile = stack.profile {
                Text(profile).font(.caption2).foregroundStyle(.secondary)
            }
            if let error = stack.error {
                Label(error, systemImage: "exclamationmark.circle")
                    .font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
            }
            ForEach(stack.processes) { process in
                Divider()
                processRow(stack, process)
            }
        }
        .padding(10)
        .background(.quaternary.opacity(0.45), in: RoundedRectangle(cornerRadius: 9))
    }

    private func processRow(_ stack: StackRow, _ process: ProcessRow) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 6) {
                Text(process.name).fontWeight(.medium).lineLimit(1).truncationMode(.middle).help(process.name)
                Spacer(minLength: 0)
                if process.failed {
                    Label("gave up", systemImage: "exclamationmark.triangle.fill").foregroundStyle(.red)
                } else {
                    Text(process.phaseLabel).foregroundStyle(.secondary)
                }
                if process.restartCount > 0 {
                    Text("\(process.restartCount) restarts").foregroundStyle(.secondary)
                }
            }
            .font(.caption)
            if let target = stack.target(for: process) {
                HStack(spacing: 6) {
                    if ProcessAction.restart.available(for: stack, process: process) {
                        actionButton(.restart, target, label: "Restart")
                    }
                    actionButton(.copyLogs, target, label: "Copy Logs")
                    let ports = process.ports.filter { ProcessAction.open($0).available(for: stack, process: process) }
                    if let first = ports.first {
                        if ports.count == 1 {
                            actionButton(.open(first), target, label: "Open URL :\(first.port)")
                        } else {
                            Menu("Open URL") {
                                ForEach(ports.indices, id: \.self) { index in
                                    let port = ports[index]
                                    actionButton(.open(port), target, label: "\(port.name) :\(port.port)")
                                }
                            }
                            .fixedSize()
                        }
                    }
                }
                .controlSize(.small)
                .disabled(model.pendingRestart != nil)
            }
        }
    }

    private func actionButton(_ action: ProcessAction, _ target: ProcessTarget, label: String) -> some View {
        Button(label) { model.request(action, target) }
            .accessibilityHint("\(target.name) in \(target.stackID)")
            .disabled(!model.eligible(action, target))
    }

    private func confirmation(_ target: ProcessTarget) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text("Restart \(target.name)?").font(.headline)
            Text("Only in \(target.stackID), manager PID \(target.pid).")
            Text(target.root).font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                .help(target.root)
            HStack {
                Spacer()
                Button("Cancel", action: model.cancelRestart).keyboardShortcut(.cancelAction)
                Button("Confirm Restart", role: .destructive, action: model.confirmRestart)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var footer: some View {
        HStack(spacing: 8) {
            if model.working { ProgressView().controlSize(.small) }
            if let message = model.message {
                Text(message).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
            } else if model.demo {
                Text("Sample data · No system actions").font(.caption).foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
            Button("Quit devdeck", action: quit)
        }
        .padding(12)
    }
}
