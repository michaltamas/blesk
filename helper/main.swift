// A small program next to Blesk for what macOS 27 offers only to Swift: photos of the same person,
// a description of a photo, selecting things in it by clicks and finding a dirty lens. Blesk starts it when somebody asks for that and talks to it over text lines.
// Everything stays on this Mac. The answers start with "#", the system writes its own notes among them.

import Foundation
import FoundationModels
import MediaIntelligence
import Vision

func say(_ parts: String...) {
    print("#" + parts.joined(separator: "\t"))
}

/// `people <folder with what is already known>`. Asked by lines:
/// `A id path` adds a photo, an empty line lets the added ones be looked at, `G` asks for the groups.
func people(_ folder: String) async throws {
    let analyzer = try FaceGroupAnalyzer(workingDirectory: URL(fileURLWithPath: folder, isDirectory: true))
    for try await id in analyzer.allAssetIDs {
        say("H", id.rawValue)
    }
    say("R")
    var waiting: [MediaIntelligenceImageAsset] = []
    while let line = readLine() {
        let p = line.split(separator: "\t", maxSplits: 2).map(String.init)
        if p.isEmpty {
            for try await done in try await analyzer.insertOrUpdateAssets(waiting) {
                _ = done
            }
            waiting = []
            say("D")
        } else if p[0] == "A", p.count == 3 {
            waiting.append(.init(id: .init(p[1]), kind: .url(URL(fileURLWithPath: p[2]))))
        } else if p[0] == "G" {
            try await analyzer.update()
            for try await group in analyzer.allFacesByEntityID {
                for f in group.faces {
                    let b = f.bounds
                    say("F", group.entityID.rawValue, f.id.rawValue, f.assetID.rawValue, "\(b.minX) \(b.minY) \(b.width) \(b.height)")
                }
            }
            say("E")
        }
    }
}

@Generable
struct Description {
    @Guide(description: "5 to 8 keywords, each one or two words, only what is clearly visible")
    var keywords: [String]
    @Guide(description: "one plain sentence about what is in the photo")
    var caption: String
}

/// `describe <language> <picture>`
func describe(_ language: String, _ picture: String) async throws {
    guard case .available = SystemLanguageModel.default.availability else { return say("X") }
    let session = LanguageModelSession(instructions: "You describe photos for a photo archive. Write in \(language).")
    let answer = try await session.respond(generating: Description.self) {
        "Describe this photo."
        Attachment(imageURL: URL(fileURLWithPath: picture))
    }
    let clean = { (s: String) in s.components(separatedBy: .newlines).joined(separator: " ").replacingOccurrences(of: "\t", with: " ") }
    answer.content.keywords.forEach { say("K", clean($0)) }
    say("C", clean(answer.content.caption))
}

/// A picture given as raw points.
func raw(_ file: URL, _ w: Int, _ h: Int) -> CGImage? {
    guard let data = try? Data(contentsOf: file), data.count == w * h * 4, let from = CGDataProvider(data: data as CFData),
          let space = CGColorSpace(name: CGColorSpace.displayP3) else { return nil }
    return CGImage(width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: w * 4, space: space,
                   bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue), provider: from, decode: nil,
                   shouldInterpolate: false, intent: .defaultIntent)
}

/// `smudge`. For every `P width height file` says how likely the lens was dirty, from 0 to 1.
func smudge() async throws {
    while let line = readLine() {
        let p = line.components(separatedBy: "\t")
        guard p[0] == "P", p.count == 4, let w = Int(p[1]), let h = Int(p[2]), let picture = raw(URL(fileURLWithPath: p[3]), w, h),
              let seen = try? await DetectLensSmudgeRequest().perform(on: picture) else {
            say("N")
            continue
        }
        say("U", "\(seen.confidence)")
    }
}

func isReady(_ ask: GenerateIterativeSegmentationRequest) async -> Bool {
    if case .ready = await ask.assetStatus { true } else { false }
}

/// `select`. Asked by lines: `P width height file` gives a picture as raw points, `S` with places
/// (`x y 1` belongs to the selection, `x y 0` does not) writes the mask into the same file, a byte per point.
func select() async throws {
    var picture: CGImage?
    var file = URL(fileURLWithPath: "/")
    var loading: Task<Void, Never>?
    while let line = readLine() {
        let p = line.components(separatedBy: "\t")
        if p[0] == "P", p.count == 4, let w = Int(p[1]), let h = Int(p[2]) {
            file = URL(fileURLWithPath: p[3])
            picture = raw(file, w, h)
            say(picture == nil ? "X" : "P")
            continue
        }
        // Vision counts from the bottom.
        let clicks = p.dropFirst().compactMap { c -> (NormalizedPoint, Bool)? in
            let n = c.split(separator: " ").compactMap { Double($0) }
            return n.count == 3 ? (NormalizedPoint(x: n[0], y: 1 - n[1]), n[2] == 1) : nil
        }
        guard p[0] == "S", let picture, let first = clicks.first, first.1 else { return say("X") }
        let ask = GenerateIterativeSegmentationRequest(seedPoint: first.0)
        ask.qualityLevel = .accurate
        // Every program has to ask for the model, even when the system already has it.
        var ready = await isReady(ask)
        if !ready, loading == nil {
            loading = Task { try? await ask.downloadAssets() }
        }
        for _ in 0..<80 where !ready {
            try await Task.sleep(for: .milliseconds(100))
            ready = await isReady(ask)
        }
        guard ready else {
            loading = nil
            say("W")
            continue
        }
        var found = try await ask.perform(on: picture)
        for (at, belongs) in clicks.dropFirst() {
            try belongs ? ask.addIncludedPoint(at) : ask.addExcludedPoint(at)
            found = try await ask.perform(on: picture)
        }
        guard let found else {
            say("N")
            continue
        }
        let (w, h) = (picture.width, picture.height)
        var out = Data(count: w * h)
        let mask = try found.cgImage
        let done = out.withUnsafeMutableBytes { b in
            guard let to = CGContext(data: b.baseAddress, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w,
                                     space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue) else { return false }
            to.draw(mask, in: CGRect(x: 0, y: 0, width: w, height: h))
            return true
        }
        guard done else { return say("X") }
        try out.write(to: file)
        say("M")
    }
}

@main
struct Helper {
    static func main() async {
        setvbuf(stdout, nil, _IOLBF, 0)
        let a = CommandLine.arguments
        do {
            switch a.dropFirst().first {
            case "people" where a.count == 3: try await people(a[2])
            case "smudge" where a.count == 2: try await smudge()
            case "select" where a.count == 2: try await select()
            case "describe" where a.count == 4: try await describe(a[2], a[3])
            default: exit(2)
            }
        } catch {
            say("X")
            exit(1)
        }
    }
}
