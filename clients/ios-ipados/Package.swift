// swift-tools-version: 5.9
import PackageDescription

// 先执行 `./scripts/build-xcframework.sh` 生成含 `CGameWarsCore` modulemap 的 `Frameworks/GameWarsCore.xcframework`。
let package = Package(
    name: "GameWarsApple",
    platforms: [
        .iOS(.v16) // 统一覆盖 ① iPhone (iOS 16+) 与 ③ iPad (iPadOS 16+)
    ],
    products: [
        .library(name: "GameWarsKit", targets: ["GameWarsKit"])
    ],
    targets: [
        .binaryTarget(
            name: "CGameWarsCore",
            path: "Frameworks/GameWarsCore.xcframework"
        ),
        .target(
            name: "GameWarsKit",
            dependencies: ["CGameWarsCore"],
            path: "Sources/GameWarsKit",
            linkerSettings: [
                .linkedLibrary("resolv"),
                .linkedFramework("WebKit"),
                .linkedFramework("AVFoundation"),
                .linkedFramework("AuthenticationServices"),
                .linkedFramework("GameController"),
                .linkedFramework("Security")
            ]
        )
    ]
)
