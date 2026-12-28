import Foundation

/// Unified backend interface — the only place that knows route paths.
///
/// Every client (PC/web Vue shell, this native app, the native host bridge) talks to the same
/// `aiapp-server` HTTP API; a backend route change is a one-line edit here.
struct AiappApi {
    var baseURL: URL

    init(baseURL: URL) {
        self.baseURL = baseURL
    }

    // MARK: - Routes

    func renderURL(appID: String, lang: String) -> URL? {
        var components = URLComponents(url: baseURL, resolvingAgainstBaseURL: false)
        components?.queryItems = [
            URLQueryItem(name: "app", value: appID),
            URLQueryItem(name: "lang", value: lang),
        ]
        return components?.url
    }

    func wasmURL(appID: String) -> URL? {
        baseURL.appendingPathComponent("api/app/\(appID)/wasm")
    }

    // MARK: - Calls

    func market() async throws -> [MarketApp] {
        let response: MarketResponse = try await get("api/market")
        return response.apps
    }

    func appDetail(_ id: String, lang: String) async throws -> AppDetailResponse {
        try await get("api/app/\(id)", query: [URLQueryItem(name: "lang", value: lang)])
    }

    func uninstall(_ id: String) async throws {
        _ = try await post("api/uninstall", body: ["id": id])
    }

    func me() async throws -> CurrentUser? {
        let response: MeResponse = try await get("api/auth/me")
        return response.ok ? response.user : nil
    }

    // MARK: - Transport

    private func makeURL(_ path: String, query: [URLQueryItem] = []) throws -> URL {
        guard var components = URLComponents(
            url: baseURL.appendingPathComponent(path),
            resolvingAgainstBaseURL: false
        ) else {
            throw AiappApiError.invalidURL(path)
        }
        if !query.isEmpty { components.queryItems = query }
        guard let url = components.url else { throw AiappApiError.invalidURL(path) }
        return url
    }

    private func get<T: Decodable>(_ path: String, query: [URLQueryItem] = []) async throws -> T {
        var request = URLRequest(url: try makeURL(path, query: query))
        request.httpMethod = "GET"
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        let data = try await send(request)
        return try JSONDecoder().decode(T.self, from: data)
    }

    @discardableResult
    private func post(_ path: String, body: [String: String]) async throws -> Data {
        var request = URLRequest(url: try makeURL(path))
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONSerialization.data(withJSONObject: body)
        return try await send(request)
    }

    private func send(_ request: URLRequest) async throws -> Data {
        let (data, response) = try await URLSession.shared.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw AiappApiError.transport("no HTTP response")
        }
        guard (200..<300).contains(http.statusCode) else {
            let message = String(data: data, encoding: .utf8) ?? ""
            throw AiappApiError.status(http.statusCode, message)
        }
        return data
    }
}

enum AiappApiError: LocalizedError {
    case invalidURL(String)
    case transport(String)
    case status(Int, String)

    var errorDescription: String? {
        switch self {
        case let .invalidURL(path): return "invalid backend URL for \(path)"
        case let .transport(message): return message
        case let .status(code, body): return "HTTP \(code) \(body.prefix(160))"
        }
    }
}
