import Foundation

public struct FfiEnvelope<T: Decodable>: Decodable {
    public let ok: Bool
    public let result: T?
    public let error: String?
}

public struct GameWarsCacheStats: Codable, Equatable {
    public let quotaBytes: UInt64
    public let usedBytes: UInt64
    public let blobCount: Int
    public let pinnedBlobCount: Int
    public let permanentSaveCount: Int
}

public struct GameWarsFeedClip: Codable, Equatable, Identifiable, Sendable {
    public var id: String { "\(kind)-\(clipPath)" }
    public let title: String
    public let clipPath: String
    public let clipUrl: String
    public let durationMs: UInt32
    public let kind: String
    public let sliceId: String?
    public let loadoutTags: [String]?
    public let preloadFiles: [String]?
    public let preloadBytes: UInt64?
    public let presetPath: String?
}

public struct GameWarsFeedGame: Codable, Equatable, Identifiable, Sendable {
    public var id: String { publicationId }
    public let publicationId: String
    public let gameId: String
    public let versionId: String
    public let slug: String
    public let label: String
    public let title: String
    public let summary: String
    public let orientation: String
    public let controls: [String]
    public let entryPath: String
    public let totalBytes: UInt64
    public let bootFiles: [String]
    public let clips: [GameWarsFeedClip]
    public let defaultClimaxSliceId: String
}

public struct GameWarsPlayLaunchTicket: Codable, Equatable, Sendable {
    public let sessionId: String
    public let bootToken: String
    public let authGeneration: UInt64
    public let saveNamespace: String
    public let generation: UInt64
    public let publicationId: String
    public let gameId: String
    public let entryPath: String
    public let mode: String
    public let sliceId: String
    public let sliceTitle: String
    public let loadoutTags: [String]
    public let presetPath: String
}

public struct GameWarsStageState: Codable, Equatable {
    public let type: String
    public let sessionId: String?
    public let generation: UInt64?
    public let mode: String?
    public let sliceId: String?
    public let presetPath: String?
    public let firstFrameReady: Bool?
    public let capsuleExpanded: Bool?

    public var isPlaying: Bool { type == "playing" }
    public var isReady: Bool { firstFrameReady == true }
}

public struct GameWarsFeedSnapshot: Codable, Equatable {
    public let totalGames: Int
    public let gameIndex: Int
    public let clipIndex: Int
    public let stage: GameWarsStageState
    public let videoDecoderActive: Bool
    public let currentGame: GameWarsFeedGame?
    public let currentClip: GameWarsFeedClip?
    public let activeTicket: GameWarsPlayLaunchTicket?
}

public struct GameWarsEngineStatus: Codable, Equatable {
    public let apiOrigin: String
    public let platform: String
    public let authenticatedPrincipal: String?
    public let saveNamespace: String
    public let playModeIoLocked: Bool
    public let cache: GameWarsCacheStats
    public let feed: GameWarsFeedSnapshot
}

public struct GameWarsPkceChallenge: Codable, Equatable {
    public let state: String
    public let codeChallenge: String
    public let authorizeUrl: String
    public let redirectUri: String
    public let issuer: String
    public let clientId: String
}

public struct GameWarsVfsResolvedAsset: Sendable {
    public let status: Int
    public let contentType: String
    public let contentRange: String?
    public let etag: String
    public let totalSize: UInt64
    public let fromDiskCache: Bool
    public let data: Data
}
