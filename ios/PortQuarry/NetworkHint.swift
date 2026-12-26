import SwiftUI

/// A short note over the guest when iOS 6 tried to use the network while Guest network access
/// was off. It shows once per launch and goes by itself, without stopping the guest.
struct NetworkHint: View {
    @EnvironmentObject private var session: GuestSession

    var body: some View {
        VStack {
            if session.showsNetworkHint {
                Text(L("iOS 6 tried to use the network. Turn on Guest network access in Settings to allow it."))
                    .font(.footnote)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .padding(.horizontal, 16)
                    .padding(.top, 8)
                    .onTapGesture { session.showsNetworkHint = false }
                    .transition(.move(edge: .top).combined(with: .opacity))
            }
        }
        .animation(.easeInOut(duration: 0.25), value: session.showsNetworkHint)
    }
}
