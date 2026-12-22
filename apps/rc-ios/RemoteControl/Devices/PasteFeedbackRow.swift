import SwiftUI

/// Result of the last paste in the add sheet: a green check or an orange warning.
struct PasteFeedbackRow: View {
    let feedback: Feedback

    private var symbol: String {
        feedback.ok ? "checkmark.circle.fill" : "exclamationmark.circle.fill"
    }

    private var iconColor: Color {
        feedback.ok ? .green : .orange
    }

    var body: some View {
        Label {
            Text(feedback.message)
                .foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true)
        } icon: {
            Image(systemName: symbol)
                .foregroundStyle(iconColor)
        }
    }
}
