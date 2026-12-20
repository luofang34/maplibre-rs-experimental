// swift-tools-version: 6.0

import PackageDescription

let package = Package(
    name: "MapLibreKit",
    platforms: [
        .iOS(.v17),
        .macOS(.v14),
    ],
    products: [
        .library(
            name: "MapLibreKit",
            targets: ["MapLibreKit"]
        ),
    ],
    targets: [
        .binaryTarget(
            name: "MapLibreMobileFFI",
            path: "../build/MapLibreMobileFFI.xcframework"
        ),
        .target(
            name: "maplibre_mobileFFI",
            dependencies: ["MapLibreMobileFFI"]
        ),
        .target(
            name: "MapLibreKit",
            dependencies: ["maplibre_mobileFFI"]
        ),
    ]
)
