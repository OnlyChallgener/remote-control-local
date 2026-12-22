import SwiftUI

/// Status card shown until the first frame arrives: connecting, waiting for consent, paused,
/// disconnected or failed. When the stream already had a frame, the video behind is dimmed.
struct ConnectingOverlay: View {
    @ObservedObject var model: AppModel

    /// Diameter of the state icon's circle.
    private static let iconSize: CGFloat = 56
    /// Widest the card gets.
    private static let cardMaxWidth: CGFloat = 380

    var body: some View {
        ZStack {
            // Keep the last frame visible while paused, but block touches to the changed desktop.
            Color.black.opacity(model.hasFirstFrame ? 0.35 : 0.001)
                .ignoresSafeArea()
                .contentShape(Rectangle())
                .accessibilityHidden(true)

            // Scroll only when the card does not fit (landscape iPhone, large Dynamic Type).
            ViewThatFits(in: .vertical) {
                card
                    .padding(Theme.Spacing.xxl)
                ScrollView {
                    card
                        .padding(Theme.Spacing.xxl)
                }
                .scrollIndicators(.hidden)
            }
        }
    }

    private var card: some View {
        VStack(spacing: Theme.Spacing.l) {
            statusIcon

            VStack(spacing: Theme.Spacing.xs) {
                Text(title)
                    .font(.title3.bold())
                    .multilineTextAlignment(.center)

                if let device = model.activeDevice {
                    Label(device.displayName, systemImage: device.symbolName)
                        .font(.subheadline)
                        .lineLimit(1)
                }

                if !detail.isEmpty {
                    Text(detail)
                        .font(.subheadline)
                        .multilineTextAlignment(.center)
                }
            }
            .foregroundStyle(.primary)

            actions
        }
        .padding(Theme.Spacing.xl)
        .frame(maxWidth: Self.cardMaxWidth)
        .floatingGlass(in: RoundedRectangle(cornerRadius: Theme.Radius.panel, style: .continuous))
        .glassMaterializeTransition()
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var statusIcon: some View {
        switch model.phase {
        case .error, .disconnected:
            stateSymbol("exclamationmark.triangle.fill", color: .orange)
        case .waitingConsent:
            stateSymbol("hand.raised.fill", color: .yellow)
        case .connected where model.hasBlockingHint:
            switch model.hintCode {
            case AppModel.rdpHintCode:
                stateSymbol("display.trianglebadge.exclamationmark", color: .orange)
            case AppModel.lockedHintCode:
                stateSymbol("lock.fill", color: .orange)
            case AppModel.uacHintCode:
                stateSymbol("shield.lefthalf.filled", color: .orange)
            default:
                stateSymbol("exclamationmark.triangle.fill", color: .orange)
            }
        default:
            ProgressView()
                .controlSize(.large)
                .tint(.primary)
                .frame(width: Self.iconSize, height: Self.iconSize)
                .background(Theme.Colors.onGlassFill, in: Circle())
        }
    }

    /// A state symbol in a circle filled with a faint wash of the same colour.
    private func stateSymbol(_ name: String, color: Color) -> some View {
        Image(systemName: name)
            .font(.title2)
            .foregroundStyle(color)
            .frame(width: Self.iconSize, height: Self.iconSize)
            .background(color.opacity(0.2), in: Circle())
            .accessibilityHidden(true)
    }

    /// Filled buttons, not glass, because they sit on the glass card.
    /// Side by side when they fit, stacked at large text sizes.
    private var actions: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: Theme.Spacing.m) { actionButtons }
            VStack(spacing: Theme.Spacing.s) { actionButtons }
        }
        .controlSize(.large)
        .padding(.top, Theme.Spacing.xxs)
    }

    @ViewBuilder
    private var actionButtons: some View {
        if isFailure {
            // Bold label: white on the accent fill needs the weight to stay readable.
            Button(action: reconnect) {
                Text("重新连接").bold()
            }
            .buttonStyle(.borderedProminent)
        }
        switch model.phase {
        case .connecting, .waitingConsent:
            Button("取消连接", action: disconnect)
                .buttonStyle(.bordered)
                .tint(.primary)
        case .error, .disconnected:
            Button("返回电脑列表", action: disconnect)
                .buttonStyle(.bordered)
                .tint(.primary)
        case .paused, .connected:
            if model.canCancelDisplaySwitch {
                Button("Cancel display switch", action: disconnect)
                    .buttonStyle(.bordered)
                    .tint(.primary)
            } else {
                Button("返回桌面预览", action: returnToHub)
                    .buttonStyle(.bordered)
                    .tint(.primary)
            }
        case .idle:
            EmptyView()
        }
    }

    // MARK: - State

    private var isFailure: Bool {
        model.phase == .error || model.phase == .disconnected
    }

    private var title: String {
        switch model.phase {
        case .waitingConsent: return "等待电脑允许…"
        case .connected:
            switch model.hintCode {
            case AppModel.rdpHintCode: return "远程桌面 (RDP) 占用中"
            case AppModel.lockedHintCode: return "电脑已锁屏"
            case AppModel.uacHintCode: return "等待电脑端权限确认"
            case 0, AppModel.elevatedHintCode: return "正在接收画面…"
            default: return "画面暂时不可用"
            }
        case .paused: return "画面已暂停"
        case .disconnected: return "连接已断开"
        case .error: return "连接失败"
        default: return model.sessionMessage.isEmpty ? "正在连接…" : model.sessionMessage
        }
    }

    private var detail: String {
        switch model.phase {
        case .waitingConsent: return "请在电脑上点「允许」"
        case .connecting: return model.hasBlockingHint ? model.hintMessage : ""
        case .idle: return ""
        default:
            if model.hasBlockingHint && !model.hintMessage.isEmpty && model.phase == .connected { return model.hintMessage }
            return model.phase == .connected ? "" : model.sessionMessage
        }
    }

    // MARK: - Actions

    private func reconnect() {
        model.reconnect()
    }

    private func disconnect() {
        model.disconnect()
    }

    private func returnToHub() {
        model.returnToHub()
    }
}
