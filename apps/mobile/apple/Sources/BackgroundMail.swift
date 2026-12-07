import BackgroundTasks
import Observation
import UIKit
import UserNotifications

@MainActor @Observable
final class MailAppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    /// Replaced when the review demo starts or ends: a model and its planner stay with the store they opened.
    private(set) var model = MailModel()
    private(set) var planner = PlannerModel()
    private var requestingPermission = false
    static let refreshIdentifier = "app.lagommail.refresh"

    func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        adopt(model)
        BGTaskScheduler.shared.register(forTaskWithIdentifier: Self.refreshIdentifier, using: .main) { task in
            self.refresh(task)
        }
        return true
    }

    private func adopt(_ model: MailModel) {
        model.onPlannerError = { [weak planner] reason in planner?.reportSyncError(reason) }
        model.keepAlive = {
            var task = UIBackgroundTaskIdentifier.invalid
            task = UIApplication.shared.beginBackgroundTask(withName: "Send mail") { UIApplication.shared.endBackgroundTask(task) }
            return { UIApplication.shared.endBackgroundTask(task) }
        }
        model.setReview = { [weak self] on in self?.setReview(on) }
    }

    /// Enters or leaves the review demo with a new model on the other store. The old model finishes what it still
    /// runs on its own store, in its own mode. Neither store is changed.
    private func setReview(_ on: Bool) {
        Storage.review = on
        model = MailModel()
        planner = PlannerModel()
        adopt(model)
    }

    static func schedule() {
        let request = BGAppRefreshTaskRequest(identifier: refreshIdentifier)
        request.earliestBeginDate = Date(timeIntervalSinceNow: 15 * 60)
        try? BGTaskScheduler.shared.submit(request)
    }

    private func refresh(_ task: BGTask) {
        Self.schedule()
        var completed = false
        let finish: @MainActor (Bool) -> Void = { success in
            guard !completed else { return }
            completed = true
            task.expirationHandler = nil
            task.setTaskCompleted(success: success)
        }
        let sync = Task {
            // The demo has no server to ask.
            if Storage.demo { finish(true); return }
            do {
                // A separate handle scopes cancellation; the underlying stores are shared with the UI.
                let core = try await MailModel.openCore()
                try Task.checkCancellation()
                let rows = try await withTaskCancellationHandler {
                    try await core.backgroundSync()
                } onCancel: {
                    core.cancelBackgroundSync()
                }
                // Synced Inboxes have advanced past these rows: post them even after expiration.
                for notice in mailNotices(rows) {
                    let content = UNMutableNotificationContent()
                    content.title = notice.title
                    content.body = notice.body
                    content.sound = .default
                    content.threadIdentifier = notice.target.account
                    content.userInfo = ["account": notice.target.account, "message": String(notice.target.message)]
                    try await UNUserNotificationCenter.current().add(UNNotificationRequest(
                        identifier: "mail-\(notice.target.account)", content: content, trigger: nil))
                }
                finish(true)
            } catch {
                // Locked stores and credentials stay silent; the next refresh is already scheduled.
                finish(false)
            }
        }
        // The cancel flag stops before the next account; the task then posts what it found and finishes.
        // shortcut: a sync stuck inside one account outlives expiration and iOS ends the process; add a network timeout if that shows up.
        task.expirationHandler = { sync.cancel() }
    }

    func requestPermission() async {
        guard UIApplication.shared.applicationState == .active, !model.accounts.isEmpty,
              !requestingPermission else { return }
        requestingPermission = true
        defer { requestingPermission = false }
        let center = UNUserNotificationCenter.current()
        guard await center.notificationSettings().authorizationStatus == .notDetermined,
              UIApplication.shared.applicationState == .active else { return }
        _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge])
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                            withCompletionHandler completionHandler: @escaping () -> Void) {
        let info = response.notification.request.content.userInfo
        guard let account = info["account"] as? String, let value = info["message"] as? String,
              let message = Int64(value) else { completionHandler(); return }
        Task { @MainActor in
            // A real account's notification means nothing in the demo store.
            if !model.demo { model.openNotification(MailTarget(account: account, message: message)) }
            completionHandler()
        }
    }
}
