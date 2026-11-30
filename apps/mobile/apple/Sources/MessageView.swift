import SwiftUI
import WebKit
import QuickLook

struct ConversationView: View {
    @Bindable var model: MailModel

    var body: some View {
        // Most mail is a single message: keep the full-height reading view for it.
        if model.messages.count == 1, let message = model.messages.first {
            MessageView(message: message, model: model)
        } else {
            thread
        }
    }

    private var thread: some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(model.messages, id: \.row.id) { message in
                    let row = message.row
                    let sender = RowPresentation(row).sender
                    let expanded = model.expandedIDs.contains(row.id)
                    Button { Task { await model.toggleMessage(row.id) } } label: {
                        HStack(spacing: 8) {
                            Icon(expanded ? "chevron" : "chevron-right")
                            Text(sender).lagomFont(.base, row.unread ? .semibold : .regular)
                            Text(row.preview).lagomFont(.snippet).foregroundStyle(Theme.secondary)
                            Spacer(minLength: 0)
                            Text(DateWords().listTime(RowPresentation(row).date)).lagomFont(.small)
                        }
                        .lineLimit(1).frame(minHeight: 44).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("\(expanded ? "Collapse" : "Expand") message from \(sender)")
                    .accessibilityValue("\(DateWords().readingDate(RowPresentation(row).date)), \(row.preview)")
                    if expanded {
                        // shortcut: like desktop, each expanded body scrolls independently; measure HTML for continuous scrolling later.
                        MessageView(message: message, model: model, embedded: true).frame(height: 560)
                    }
                    Theme.line.frame(height: 1)
                }
            }
            // The conversation takes the page edges once; its embedded bodies add none of their own.
            .pageEdges()
        }
    }
}

/// The desktop reading pane: the subject, then the message card (sender, date, actions menu, body,
/// attachments), then the reply box.
struct MessageView: View {
    let message: MailMessage
    @Bindable var model: MailModel
    /// A body inside a conversation, which already sits on the page edges.
    var embedded = false
    @Environment(\.colorScheme) private var scheme
    @Environment(\.horizontalSizeClass) private var width
    @Environment(\.railInset) private var railInset
    @Environment(\.openURL) private var openURL
    @State private var showText = false
    @State private var fullText = false
    @State private var confirmUnsubscribe = false

    var body: some View {
        let row = message.row
        let pad: CGFloat = width == .regular ? 24 : 16
        VStack(alignment: .leading, spacing: 16) {
            Text(RowPresentation(row).subject).font(.custom(Theme.Face.display, size: TextSize.subject.points, relativeTo: .title2)).lineLimit(3).textSelection(.enabled)
                .accessibilityAddTraits(.isHeader)
            VStack(alignment: .leading, spacing: 20) {
                header
                if let offer = message.unsubscribe { unsubscribeLine(offer) }
                if message.htmlBody != nil && !showText && !model.remoteImagesIDs.contains(row.id) {
                    HStack(spacing: 10) {
                        HouseButton(title: "Load remote images", icon: "image") { model.loadRemoteImages(id: row.id) }
                        Text("Remote images are blocked").lagomFont(.small).foregroundStyle(Theme.secondary)
                    }
                }
                content
                if !message.attachments.isEmpty { attachments }
            }
            .padding(width == .regular ? 20 : 16)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(Theme.raised, in: RoundedRectangle(cornerRadius: Theme.Radius.card))
            // On the Duo, Reply sits in the right column instead.
            if railInset == 0 { Button { Task { await model.prepareCompose(id: row.id, kind: .reply) } } label: {
                HStack(spacing: 8) {
                    Icon("reply")
                    Text("Reply to \(RowPresentation(row).sender)").lagomFont(.base).lineLimit(1)
                    Spacer(minLength: 0)
                    if model.preparingCompose { CalmProgress(label: "Preparing message") }
                }
                .foregroundStyle(Theme.secondary)
                .padding(.horizontal, 12).frame(minHeight: 44)
                .background(Theme.subtle, in: RoundedRectangle(cornerRadius: Theme.Radius.control))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(model.preparingCompose) }
        }
        // The pages' shared edges, so the subject starts on the list header's line.
        // The bottom mirrors the page top: 8 pt over the safe area, so Reply sits on the sidebar's Settings line.
        .pageEdges(top: !embedded, sides: !embedded).padding(.bottom, railInset > 0 ? pad : 8)
        // An embedded body's edges sit outside it, so its cap is the reading width alone.
        .frame(maxWidth: embedded ? 760 : 760 + 2 * pad, maxHeight: .infinity, alignment: .topLeading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .foregroundStyle(Theme.ink)
        .quickLookPreview($model.attachmentURL)
        .onChange(of: message.row.id) { _, _ in showText = false; fullText = false }
    }

    /// One quiet line above the body. Nothing runs before the confirm.
    // shortcut: no "Move all from this sender to Trash" offer; there is no sender-wide bulk move to reuse yet.
    private func unsubscribeLine(_ offer: UnsubscribeOffer) -> some View {
        let id = message.row.id
        return Group {
            if model.unsubscribedIDs.contains(id) {
                Text("Unsubscribed")
            } else if model.unsubscribingID == id {
                Text("Unsubscribing…")
            } else {
                Button("Unsubscribe from \(offer.list)") { confirmUnsubscribe = true }
                    .buttonStyle(.plain).frame(minHeight: 44)
            }
        }
        .lagomFont(.small).foregroundStyle(Theme.secondary).lineLimit(2)
        .confirmationDialog("Unsubscribe from \(offer.list)?", isPresented: $confirmUnsubscribe, titleVisibility: .visible) {
            Button("Unsubscribe") {
                if let link = offer.link, let url = URL(string: link), url.scheme == "https" { openURL(url) }
                else if offer.link == nil { Task { await model.unsubscribe(id: id) } }
            }
            Button("Cancel", role: .cancel) {}
        } message: { Text(offer.explain) }
    }

    /// Initials, sender, address and date, with the desktop's message menu.
    private var header: some View {
        let row = message.row
        let sender = RowPresentation(row).sender
        let initials = sender.split(separator: " ").prefix(2).compactMap(\.first).map(String.init).joined().uppercased()
        return HStack(spacing: 12) {
            Text(initials).lagomFont(.small, .semibold).lineLimit(1).minimumScaleFactor(0.5)
                .frame(width: 36, height: 36)
                .background(Theme.subtle, in: Circle())
                .accessibilityHidden(true)
            // The address wraps, and a very long one keeps its domain, so a look-alike sender stays visible.
            VStack(alignment: .leading, spacing: 2) {
                Text(sender).lagomFont(.base, .semibold).lineLimit(2)
                Text(row.senderAddress).lagomFont(.small).foregroundStyle(Theme.secondary)
                    .lineLimit(4).truncationMode(.middle).textSelection(.enabled)
                Text(DateWords().readingDate(Date(timeIntervalSince1970: TimeInterval(row.dateUnix))))
                    .lagomFont(.small).monospacedDigit().foregroundStyle(Theme.secondary)
            }
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            Menu {
                // The Duo's column replies to the open conversation; this one replies to this message.
                if railInset > 0 { Button("Reply") { Task { await model.prepareCompose(id: row.id, kind: .reply) } } }
                Button("Reply all") { Task { await model.prepareCompose(id: row.id, kind: .replyAll) } }
                Button("Forward") { Task { await model.prepareCompose(id: row.id, kind: .forward) } }
                Button(row.unread ? "Mark read" : "Mark unread") { Task { await model.setRead(id: row.id, read: row.unread) } }
                if message.htmlBody != nil {
                    Button(showText ? "Show formatted" : "Show plain text") { showText.toggle() }
                }
            } label: { Icon("more") }
                .menuStyle(.button).buttonStyle(IconButtonStyle())
                .accessibilityLabel("Message actions")
                .padding(.trailing, -10)
        }
    }

    @ViewBuilder private var content: some View {
        if let html = message.htmlBody, !showText {
            if let core = model.core {
                MailHTML(document: mailDocument(html: html, dark: scheme == .dark, messageId: message.row.id,
                                                remote: model.remoteImagesIDs.contains(message.row.id)),
                         messageID: message.row.id, core: core)
                    .id("\(message.row.id)-\(model.inlineRevision)")
            }
        } else {
            let text = message.textBody.isEmpty ? message.row.preview : message.textBody
            // One Text lays out the whole string; a body of several MB stalls it. Desktop caps at the same length.
            let shown = fullText ? text[...] : text.prefix(100_000)
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Text(shown)
                        .lagomFont(.body).lineSpacing(3)
                        .foregroundStyle(message.textBody.isEmpty ? Theme.secondary : Theme.ink)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if shown.endIndex < text.endIndex {
                        Button("Show full message") { fullText = true }.buttonStyle(HouseButtonStyle())
                    }
                }
            }
        }
    }

    private var attachments: some View {
        ScrollView(.horizontal) {
            HStack(spacing: 8) {
                ForEach(message.attachments, id: \.section) { part in
                    let name = safeAttachmentName(part.filename)
                    let size = ByteCountFormatter.string(fromByteCount: Int64(part.size), countStyle: .file)
                    let downloading = model.downloadingAttachments.contains("\(message.row.id):\(part.section)")
                    Button { Task { await model.openAttachment(messageID: message.row.id, part: part) } } label: {
                        HStack(spacing: 12) {
                            if downloading { ProgressView().accessibilityLabel("Downloading") }
                            else { Icon("attachment").foregroundStyle(Theme.secondary) }
                            Text(name).lagomFont(.snippet, .medium).lineLimit(1).truncationMode(.middle)
                            Text(size).lagomFont(.small).monospacedDigit().foregroundStyle(Theme.secondary)
                        }
                        .padding(.horizontal, 14).frame(minHeight: 44)
                        .background(Theme.subtle, in: RoundedRectangle(cornerRadius: Theme.Radius.attachment))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .disabled(downloading)
                    .accessibilityLabel("Open \(name), \(size)")
                }
            }
        }
        .scrollIndicators(.hidden)
        .accessibilityLabel("Attachments")
    }
}

/// The reading layout filled from the list row: the subject, sender and preview stand in while the
/// body loads, so the page never opens blank (docs/motion.md, Loading).
struct MessagePreview: View {
    let row: MailRow
    @Environment(\.horizontalSizeClass) private var width

    var body: some View {
        let value = RowPresentation(row)
        let pad: CGFloat = width == .regular ? 24 : 16
        VStack(alignment: .leading, spacing: 16) {
            Text(value.subject).lagomFont(.subject, .semibold).lineLimit(3).accessibilityAddTraits(.isHeader)
            VStack(alignment: .leading, spacing: 20) {
                Text(value.sender).lagomFont(.base, .semibold).lineLimit(2).frame(minHeight: 36)
                Text(value.preview).lagomFont(.body).lineSpacing(3).foregroundStyle(Theme.secondary)
            }
            .padding(width == .regular ? 20 : 16)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(Theme.raised, in: RoundedRectangle(cornerRadius: Theme.Radius.card))
        }
        // The pages' shared edges, so the subject starts on the list header's line.
        .pageEdges().padding(.bottom, pad)
        .frame(maxWidth: 760 + 2 * pad, maxHeight: .infinity, alignment: .topLeading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .foregroundStyle(Theme.ink)
    }
}

struct MailHTML: UIViewRepresentable {
    let document: String
    let messageID: Int64
    let core: LagomCore

    func makeCoordinator() -> Coordinator { Coordinator(messageID: messageID, core: core) }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.setURLSchemeHandler(context.coordinator.images, forURLScheme: "lagom-cid")
        configuration.defaultWebpagePreferences.allowsContentJavaScript = false
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        configuration.websiteDataStore = .nonPersistent()
        let view = WKWebView(frame: .zero, configuration: configuration)
        view.navigationDelegate = context.coordinator
        // A long-press preview would fetch the link outside the navigation delegate and the CSP.
        view.allowsLinkPreview = false
        view.isOpaque = false
        view.backgroundColor = .clear
        return view
    }

    func updateUIView(_ view: WKWebView, context: Context) {
        guard context.coordinator.document != document else { return }
        context.coordinator.document = document
        context.coordinator.initialLoad = true
        view.loadHTMLString(document, baseURL: nil)
    }

    @MainActor final class Coordinator: NSObject, WKNavigationDelegate {
        let images: InlineImages
        init(messageID: Int64, core: LagomCore) { images = InlineImages(messageID: messageID, core: core) }
        var document = ""
        var initialLoad = false

        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
            if initialLoad && action.navigationType == .other && action.targetFrame?.isMainFrame == true && action.request.url?.absoluteString == "about:blank" {
                initialLoad = false
                decisionHandler(.allow)
                return
            }
            decisionHandler(.cancel)
            if action.navigationType == .linkActivated, let url = action.request.url,
               ["http", "https", "mailto"].contains(url.scheme?.lowercased() ?? "") {
                UIApplication.shared.open(url)
            }
        }
    }
}

@MainActor final class InlineImages: NSObject, WKURLSchemeHandler {
    let messageID: Int64
    let core: LagomCore
    private var tasks: [ObjectIdentifier: Task<Void, Never>] = [:]

    init(messageID: Int64, core: LagomCore) {
        self.messageID = messageID
        self.core = core
    }

    func webView(_ webView: WKWebView, start urlSchemeTask: WKURLSchemeTask) {
        let key = ObjectIdentifier(urlSchemeTask)
        guard urlSchemeTask.request.httpMethod == "GET", let url = urlSchemeTask.request.url else {
            urlSchemeTask.didFailWithError(URLError(.unsupportedURL))
            return
        }
        tasks[key] = Task { [weak self] in
            guard let self else { return }
            defer { tasks[key] = nil }
            do {
                let part = try await core.inlineResource(id: messageID, request: url.absoluteString)
                guard !Task.isCancelled else { return }
                guard let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: [
                    "Content-Type": part.mimeType, "Content-Length": String(part.data.count),
                    "Content-Security-Policy": "default-src 'none'; sandbox",
                    "X-Content-Type-Options": "nosniff", "Cache-Control": "no-store"
                ]) else { throw URLError(.badServerResponse) }
                urlSchemeTask.didReceive(response)
                urlSchemeTask.didReceive(part.data)
                urlSchemeTask.didFinish()
            } catch {
                guard !Task.isCancelled else { return }
                urlSchemeTask.didFailWithError(error)
            }
        }
    }

    func webView(_ webView: WKWebView, stop urlSchemeTask: WKURLSchemeTask) {
        tasks.removeValue(forKey: ObjectIdentifier(urlSchemeTask))?.cancel()
    }
}
