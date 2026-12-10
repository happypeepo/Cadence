import AppKit
import SwiftUI

/// What the indicator shows.
@Observable final class NotchState {
    enum Phase: Equatable { case recording, transcribing, message(String) }
    var phase: Phase = .recording
    var level: Float = 0
    var live = ""
    var notchWidth: CGFloat = 0 // 0: no notch, draw a pill under the menu bar
    var barHeight: CGFloat = 32
}

/// Recording indicator around the camera notch, like the Tauri app's (crates/cadence-notch): mic-level bars left of
/// the notch, a red dot or spinner right of it, black so the cutout hides the seam. While recording, the live
/// transcript (SpeechAnalyzer's volatile results) drops down below it. Without a notch it is a pill under the
/// menu bar. Ignores the mouse; never takes focus.
@MainActor final class NotchPanel {
    let state = NotchState()
    private var panel: NSPanel?
    static let size = CGSize(width: 460, height: 120)

    func show(_ phase: NotchState.Phase) {
        state.phase = phase
        let panel = panel ?? makePanel()
        self.panel = panel
        place(panel)
        panel.orderFrontRegardless()
    }

    func hide() {
        panel?.orderOut(nil)
        state.live = ""
        state.level = 0
    }

    private func makePanel() -> NSPanel {
        let p = NSPanel(contentRect: CGRect(origin: .zero, size: Self.size), styleMask: [.borderless, .nonactivatingPanel],
                        backing: .buffered, defer: false)
        p.level = .screenSaver
        p.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = false
        p.ignoresMouseEvents = true
        p.appearance = NSAppearance(named: .darkAqua) // always black, whatever the system appearance
        p.contentView = NSHostingView(rootView: NotchView(state: state))
        return p
    }

    private func place(_ panel: NSPanel) {
        guard let screen = NSScreen.main else { return }
        let f = screen.frame
        if let l = screen.auxiliaryTopLeftArea, let r = screen.auxiliaryTopRightArea, screen.safeAreaInsets.top > 0 {
            state.notchWidth = f.width - l.width - r.width
            state.barHeight = screen.safeAreaInsets.top
            let centre = f.minX + l.width + state.notchWidth / 2
            panel.setFrame(CGRect(x: centre - Self.size.width / 2, y: f.maxY - Self.size.height, width: Self.size.width,
                                  height: Self.size.height), display: true)
        } else {
            state.notchWidth = 0
            state.barHeight = 30
            let menuBar = f.maxY - screen.visibleFrame.maxY
            panel.setFrame(CGRect(x: f.midX - Self.size.width / 2, y: f.maxY - menuBar - 6 - Self.size.height,
                                  width: Self.size.width, height: Self.size.height), display: true)
        }
    }
}

struct NotchView: View {
    let state: NotchState
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private let wing: CGFloat = 40

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                Group { if state.phase == .recording { LevelBars(level: state.level) } }.frame(width: wing)
                Spacer().frame(width: state.notchWidth == 0 ? 12 : state.notchWidth)
                status.frame(width: wing)
            }
            .frame(height: state.barHeight)
            if let text = detail {
                Text(text)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(.white.opacity(isMessage ? 1 : 0.9))
                    .lineLimit(2)
                    .truncationMode(.head)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 16)
                    .padding(.bottom, 10)
                    .padding(.top, 2)
                    .frame(maxWidth: NotchPanel.size.width - 20)
                    .transition(.opacity)
            }
        }
        .fixedSize(horizontal: detail == nil, vertical: true)
        .background(.black, in: shape)
        .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: detail)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .environment(\.colorScheme, .dark)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibilityText)
    }

    private var shape: some Shape {
        state.notchWidth == 0
            ? AnyShape(RoundedRectangle(cornerRadius: 15, style: .continuous))
            : AnyShape(UnevenRoundedRectangle(bottomLeadingRadius: 14, bottomTrailingRadius: 14, style: .continuous))
    }

    private var isMessage: Bool { if case .message = state.phase { true } else { false } }

    private var detail: String? {
        if case .message(let m) = state.phase { return m }
        return state.live.isEmpty ? nil : state.live
    }

    @ViewBuilder private var status: some View {
        switch state.phase {
        case .recording:
            Circle().fill(.red).frame(width: 8, height: 8)
                .phaseAnimator([1.0, 0.45]) { c, o in c.opacity(reduceMotion ? 1 : o) } animation: { _ in .easeInOut(duration: 0.8) }
        case .transcribing:
            Image(systemName: "ellipsis").font(.system(size: 13, weight: .bold)).foregroundStyle(.white)
                .symbolEffect(.variableColor.iterative, isActive: !reduceMotion)
        case .message:
            Image(systemName: "exclamationmark.triangle.fill").font(.system(size: 11)).foregroundStyle(.yellow)
        }
    }

    private var accessibilityText: String {
        switch state.phase {
        case .recording: "Cadence is recording"
        case .transcribing: "Cadence is transcribing"
        case .message(let m): m
        }
    }
}

private struct LevelBars: View {
    let level: Float
    private let shape: [CGFloat] = [0.45, 0.75, 1, 0.75, 0.45]

    var body: some View {
        HStack(spacing: 2) {
            ForEach(shape.indices, id: \.self) { i in
                Capsule().fill(.white).frame(width: 2.5, height: max(3, shape[i] * 14 * CGFloat(level)))
            }
        }
        .animation(.linear(duration: 0.08), value: level)
    }
}
