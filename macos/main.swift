import AppKit

let application = NSApplication.shared
application.setActivationPolicy(.regular)
let controller = JiraWindow()
application.delegate = controller
application.run()
