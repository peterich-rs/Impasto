// swift-tools-version: 5.9
import Foundation
import PackageDescription

let host = ProcessInfo.processInfo.environment["IMPASTO_ROOT"].map {
    "\($0)/crates/embedder/macos/ImpastoHost"
} ?? "../ImpastoHost"

let package = Package(
    name: "ImpastoTemplate",
    platforms: [.macOS(.v13)],
    products: [.library(name: "ImpastoTemplate", targets: ["ImpastoTemplate"])],
    dependencies: [.package(name: "ImpastoHost", path: host)],
    targets: [
        .target(name: "ImpastoTemplate", dependencies: [.product(name: "ImpastoHost", package: "ImpastoHost")])
    ]
)
