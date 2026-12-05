// Prints the window number of a process's first on-screen layer-0 window; exits 1 after 30 s.
import Foundation
import CoreGraphics
import Darwin
let pid = pid_t(CommandLine.arguments[1])!
let deadline = Date().addingTimeInterval(30)
while Date() < deadline {
    guard kill(pid, 0) == 0 else { exit(1) }
    let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    if let window = windows.first(where: {
        ($0[kCGWindowOwnerPID as String] as? Int) == Int(pid) &&
        ($0[kCGWindowLayer as String] as? Int) == 0
    }), let id = window[kCGWindowNumber as String] as? Int {
        print(id)
        exit(0)
    }
    Thread.sleep(forTimeInterval: 0.1)
}
exit(1)
