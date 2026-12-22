import SwiftUI

/// Moves the toggle cluster to a second row without rebuilding the draft field, so a width
/// change cannot interrupt marked text or first-responder focus.
struct KeyBarTopRowLayout: Layout {
    let spacing: CGFloat
    let primaryMinWidth: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let toggles = subviews[1].sizeThatFits(.unspecified)
        let idealWidth = max(primaryMinWidth, subviews[0].sizeThatFits(.unspecified).width) + spacing + toggles.width
        let width = proposal.width.flatMap { $0.isFinite ? $0 : nil } ?? idealWidth
        let rows = geometry(width: width, toggles: toggles, primary: subviews[0])
        let height = rows.stacked ? rows.primaryHeight + spacing + toggles.height : max(rows.primaryHeight, toggles.height)
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let toggles = subviews[1].sizeThatFits(.unspecified)
        let rows = geometry(width: bounds.width, toggles: toggles, primary: subviews[0])
        let primaryY = rows.stacked ? bounds.minY + rows.primaryHeight * 0.5 : bounds.midY
        let toggleY = rows.stacked ? bounds.minY + rows.primaryHeight + spacing + toggles.height * 0.5 : bounds.midY
        subviews[0].place(at: CGPoint(x: bounds.minX + rows.primaryWidth * 0.5, y: primaryY), anchor: .center, proposal: rows.proposal)
        subviews[1].place(at: CGPoint(x: bounds.maxX - toggles.width * 0.5, y: toggleY), anchor: .center, proposal: .unspecified)
    }

    private func geometry(width: CGFloat, toggles: CGSize, primary: LayoutSubview)
        -> (stacked: Bool, primaryWidth: CGFloat, primaryHeight: CGFloat, proposal: ProposedViewSize) {
        let stacked = width < primaryMinWidth + spacing + toggles.width
        let primaryWidth = stacked ? width : width - spacing - toggles.width
        let proposal = ProposedViewSize(width: primaryWidth, height: nil)
        return (stacked, primaryWidth, primary.sizeThatFits(proposal).height, proposal)
    }
}
