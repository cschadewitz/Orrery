// Whether fetching a file needs a tap first (#2548): more than 5 MiB over mobile data, a personal
// hotspot or in Low Data Mode waits until the person has seen the size and asked for it.

import Foundation
#if canImport(Network)
import Network
#endif

/// What the network in use now costs.
public struct NetworkCost: Sendable, Hashable {
    /// Mobile data or a personal hotspot.
    public var expensive: Bool
    /// Low Data Mode.
    public var constrained: Bool

    public init(expensive: Bool, constrained: Bool) {
        self.expensive = expensive
        self.constrained = constrained
    }

    public static let free = NetworkCost(expensive: false, constrained: false)
    /// Not known yet: taken for the most careful one.
    public static let unknown = NetworkCost(expensive: true, constrained: true)
}

public protocol NetworkCostSource: Sendable {
    func current() -> NetworkCost
}

public enum FileCostRule {
    /// The most that is fetched without a tap, whatever the network.
    public static let freeBytes = 5 * 1024 * 1024

    /// Whether `remaining` bytes wait for a tap. `allowed` is the size the person already said yes to.
    public static func waits(remaining: Int, cost: NetworkCost, allowed: Int) -> Bool {
        (cost.expensive || cost.constrained) && remaining > max(freeBytes, allowed)
    }
}

#if canImport(Network)
/// The system's own word for the network in use, kept up to date as it changes.
public final class SystemNetworkCost: NetworkCostSource, @unchecked Sendable {
    private let monitor = NWPathMonitor()
    private let lock = NSLock()
    private var cost = NetworkCost.unknown

    public init() {
        monitor.pathUpdateHandler = { [weak self] path in
            let cost = NetworkCost(
                expensive: path.isExpensive || path.usesInterfaceType(.cellular), constrained: path.isConstrained)
            guard let self else { return }
            self.lock.withLock { self.cost = cost }
        }
        monitor.start(queue: DispatchQueue(label: "orrery.network-cost"))
    }

    deinit { monitor.cancel() }

    public func current() -> NetworkCost {
        lock.withLock { cost }
    }
}
#endif
