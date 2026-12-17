// swift-tools-version: 6.0

import PackageDescription

let package = Package(
    name: "WebFiction",
    platforms: [
        .iOS(.v17),
    ],
    products: [
        // xtool requires exactly one library product representing the main iOS app.
        .library(
            name: "WebFiction",
            targets: ["WebFiction"]
        ),
    ],
    targets: [
        .target(
            name: "WebFictionCore"
        ),
        .target(
            name: "WebFiction",
            dependencies: ["WebFictionCore"]
        ),
        .testTarget(
            name: "WebFictionCoreTests",
            dependencies: ["WebFictionCore"]
        ),
    ]
)
