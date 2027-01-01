import AppKit
import Combine
import SwiftUI

@main
struct DevdeckMenu {
    @MainActor
    static func main() {
        let args = Array(CommandLine.arguments.dropFirst())
        let demo: Bool
        let show: Bool
        switch args {
        case []: demo = false; show = false
        case ["--demo"]: demo = true; show = false
        case ["--demo", "--show"]: demo = true; show = true
        case ["--help"], ["-h"]:
            print("Usage: DevdeckMenu [--demo [--show]]")
            return
        default:
            FileHandle.standardError.write(Data("Usage: DevdeckMenu [--demo [--show]]\n".utf8))
            exit(2)
        }
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let delegate = MenuDelegate(demo: demo, show: show)
        app.delegate = delegate
        withExtendedLifetime(delegate) { app.run() }
    }
}

@MainActor
private final class MenuDelegate: NSObject, NSApplicationDelegate, NSPopoverDelegate {
    private let model: MenuModel
    private let showOnLaunch: Bool
    private let popover = NSPopover()
    private let status = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    private var observation: AnyCancellable?
    private var signalSources: [DispatchSourceSignal] = []

    init(demo: Bool, show: Bool) {
        model = MenuModel(demo: demo)
        showOnLaunch = show
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        status.button?.target = self
        status.button?.action = #selector(toggle)
        popover.behavior = .transient
        popover.delegate = self
        popover.contentViewController = NSHostingController(rootView: MenuView(model: model) {
            NSApplication.shared.terminate(nil)
        })
        observation = model.$connection.combineLatest(model.$stacks).sink { [weak self] connection, stacks in
            self?.updateStatus(connection, stacks)
        }
        signalSources = [SIGINT, SIGTERM].map { number in
            // A caught signal's disposition is reset at exec; a SIG_IGN would be inherited by the CLI child.
            signal(number) { _ in }
            let source = DispatchSource.makeSignalSource(signal: number, queue: .main)
            source.setEventHandler { NSApplication.shared.terminate(nil) }
            source.resume()
            return source
        }
        model.connect()
        if showOnLaunch { DispatchQueue.main.async { self.toggle() } }
    }

    private func updateStatus(_ connection: MenuModel.Connection, _ stacks: [StackRow]) {
        guard let button = status.button else { return }
        let name: String
        let text: String
        if connection != .live {
            name = "exclamationmark.circle"
            text = "devdeck: not connected"
            button.contentTintColor = nil
        } else if stacks.contains(where: { $0.processes.contains(where: \.failed) }) {
            name = "exclamationmark.triangle.fill"
            text = "devdeck: a process gave up"
            button.contentTintColor = .systemRed
        } else {
            name = "square.stack"
            text = "devdeck: stacks"
            button.contentTintColor = nil
        }
        button.image = NSImage(systemSymbolName: name, accessibilityDescription: text)
        button.setAccessibilityLabel(text)
        button.toolTip = text
    }

    @objc private func toggle() {
        guard let button = status.button else { return }
        if popover.isShown {
            popover.performClose(nil)
        } else {
            popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        }
    }

    func popoverDidClose(_ notification: Notification) { model.cancelRestart() }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        model.shutdown()
        return .terminateNow
    }
}
