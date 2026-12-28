import Foundation

/// An app entry returned by `GET /api/market` (aiapp-server).
struct MarketApp: Decodable, Identifiable, Hashable {
    let id: String
    let name: String
    let description: String
    let category: String
    let version: String
    let template: String
    let platforms: [String]

    private enum CodingKeys: String, CodingKey {
        case id, name, description, category, version, template, platforms
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decodeIfPresent(String.self, forKey: .id)) ?? ""
        name = (try? c.decodeIfPresent(String.self, forKey: .name)) ?? "App"
        description = (try? c.decodeIfPresent(String.self, forKey: .description)) ?? ""
        category = (try? c.decodeIfPresent(String.self, forKey: .category)) ?? ""
        version = (try? c.decodeIfPresent(String.self, forKey: .version)) ?? ""
        template = (try? c.decodeIfPresent(String.self, forKey: .template)) ?? ""
        platforms = (try? c.decodeIfPresent([String].self, forKey: .platforms)) ?? []
    }
}

struct MarketResponse: Decodable {
    let apps: [MarketApp]
}

/// An app installed on this device (persisted locally, mirroring the PC/web store).
struct InstalledApp: Codable, Identifiable, Hashable {
    let id: String
    let name: String
    let description: String
    let category: String

    init(_ app: MarketApp) {
        id = app.id
        name = app.name
        description = app.description
        category = app.category
    }
}

struct AppDetailResponse: Decodable {
    let ok: Bool
    let app: MarketApp?
    let error: String?
}

struct CurrentUser: Decodable {
    let id: String
    let name: String
    let role: String
}

struct MeResponse: Decodable {
    let ok: Bool
    let user: CurrentUser?
}
