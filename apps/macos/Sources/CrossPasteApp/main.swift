import AppKit
import CrossPasteCore

DirectCliRunner.exitIfDirectCommand(arguments: CommandLine.arguments)

let options = LaunchOptions.parse(arguments: CommandLine.arguments)
MainActor.assumeIsolated {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)

    let delegate = AppDelegate(launchOptions: options)
    app.delegate = delegate
    app.run()
}
