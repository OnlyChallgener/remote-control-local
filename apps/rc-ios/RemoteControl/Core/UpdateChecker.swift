import Foundation

enum UpdateChecker {
    static func check(currentVersion: String) async -> AppUpdatePhase {
        var next = URL(string: "https://api.github.com/repos/Peteroooooooo/remote-control/releases?per_page=100")
        var latest: AppReleaseInfo?
        do {
            while let url = next {
                var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 10)
                request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
                request.setValue("RemoteControl-iOS", forHTTPHeaderField: "User-Agent")
                let (data, response) = try await URLSession.shared.data(for: request)
                guard let response = response as? HTTPURLResponse, (200..<300).contains(response.statusCode) else {
                    return .failed("无法获取版本信息，请稍后重试")
                }
                if let candidate = try AppUpdateParser.latestIOSRelease(from: data, currentVersion: currentVersion).get() {
                    latest = AppUpdateParser.preferredRelease(latest, candidate)
                }
                next = nextPage(in: response.value(forHTTPHeaderField: "Link"))
            }
            return latest.map(AppUpdatePhase.available) ?? .upToDate
        } catch AppUpdateParseError.invalidJSON {
            return .failed("无法解析版本信息")
        } catch AppUpdateParseError.invalidCurrentVersion {
            return .failed("无法识别当前版本")
        } catch {
            return .failed("无法获取版本信息，请检查网络")
        }
    }

    private static func nextPage(in linkHeader: String?) -> URL? {
        guard let link = linkHeader?.split(separator: ",").first(where: { $0.contains("rel=\"next\"") }),
              let start = link.firstIndex(of: "<"), let end = link.firstIndex(of: ">"), start < end,
              let url = URL(string: String(link[link.index(after: start)..<end])),
              url.scheme == "https", url.host == "api.github.com" else { return nil }
        return url
    }
}
