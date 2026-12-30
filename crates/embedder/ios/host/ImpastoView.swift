import UIKit

/// Embeddable UIKit view rendering one `ImpastoSurface` directly inside any native
/// `UIViewController` hierarchy (cards, tabs, split panes, modal sheets).
@MainActor
public final class ImpastoView: UIView {
    public let surface: ImpastoSurface
    private let metalView = MetalView()

    public init(surface: ImpastoSurface, frame: CGRect = .zero) {
        self.surface = surface
        super.init(frame: frame)
        metalView.embeddedSurface = surface
        metalView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(metalView)
        NSLayoutConstraint.activate([
            metalView.leadingAnchor.constraint(equalTo: leadingAnchor),
            metalView.trailingAnchor.constraint(equalTo: trailingAnchor),
            metalView.topAnchor.constraint(equalTo: topAnchor),
            metalView.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
    }

    @available(*, unavailable)
    public required init?(coder: NSCoder) {
        fatalError("Use init(surface:frame:)")
    }
}
