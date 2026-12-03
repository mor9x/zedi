#!/usr/bin/env swift
// Draws Zedi's app icon, a "Zi" monogram whose i is a text cursor, in a light
// and a dark appearance:
//
//     script/zedi-icon.swift crates/zed/resources
//
// writes there:
// - Zedi.icon, the Icon Composer document that script/bundle-zedi compiles
//   into the app, so that macOS 26 and later switch between the appearances;
// - app-icon-zedi.png and app-icon-zedi@2x.png, the light icon for older
//   macOS releases and the About window.
//
// The Z is drawn here rather than taken from a font, so the icon carries no
// font's license.

import AppKit
import ImageIO
import UniformTypeIdentifiers

struct Appearance {
    var name: String
    var backgroundTop: UInt32
    var backgroundBottom: UInt32
    var edgeHighlight: CGFloat
    var ink: UInt32
    var accent: UInt32
}

let light = Appearance(
    name: "light", backgroundTop: 0xF8F6F0, backgroundBottom: 0xEAE6DB, edgeHighlight: 0.7,
    ink: 0x23221F, accent: 0xD4704F)
let dark = Appearance(
    name: "dark", backgroundTop: 0x302F2B, backgroundBottom: 0x1C1B19, edgeHighlight: 0.1,
    ink: 0xF3F0E8, accent: 0xE07B57)

guard let sRGB = CGColorSpace(name: CGColorSpace.sRGB) else {
    fatalError("sRGB color space is unavailable")
}

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(
        srgbRed: CGFloat((hex >> 16) & 0xff) / 255,
        green: CGFloat((hex >> 8) & 0xff) / 255,
        blue: CGFloat(hex & 0xff) / 255,
        alpha: alpha)
}

/// The Z's outline in units of its cap height, from its bottom-left corner:
/// thin bars that taper into curved beaks, and a heavy diagonal.
let zWidth: CGFloat = 0.826
func unitZ() -> CGPath {
    let path = CGMutablePath()
    path.move(to: CGPoint(x: 0.04, y: 1.0))
    path.addLine(to: CGPoint(x: 0.80, y: 1.0))
    path.addLine(to: CGPoint(x: 0.25, y: 0.055))
    path.addCurve(
        to: CGPoint(x: 0.805, y: 0.262), control1: CGPoint(x: 0.62, y: 0.058),
        control2: CGPoint(x: 0.775, y: 0.115))
    path.addLine(to: CGPoint(x: zWidth, y: 0.262))
    path.addLine(to: CGPoint(x: zWidth, y: 0.0))
    path.addLine(to: CGPoint(x: 0.0, y: 0.0))
    path.addLine(to: CGPoint(x: 0.55, y: 0.945))
    path.addCurve(
        to: CGPoint(x: 0.061, y: 0.738), control1: CGPoint(x: 0.20, y: 0.942),
        control2: CGPoint(x: 0.078, y: 0.885))
    path.addLine(to: CGPoint(x: 0.04, y: 0.738))
    path.closeSubpath()
    return path
}

/// The monogram laid out in a square, in Core Graphics' bottom-left
/// coordinates.
struct Monogram {
    var z: CGPath
    var stem: CGRect
    var dot: CGRect

    init(in square: CGRect) {
        let capHeight = square.width * 0.45
        let gap = capHeight * 0.13
        let dotRadius = capHeight * 0.078
        let stemWidth = capHeight * 0.085
        let stemBottom = -capHeight * 0.1
        let left = square.midX - (capHeight * zWidth + gap + 2 * dotRadius) / 2
        // The optical center sits a little above the geometric one.
        let baseline = square.midY - (capHeight + stemBottom) / 2 + square.width * 0.01

        var transform = CGAffineTransform(translationX: left, y: baseline)
            .scaledBy(x: capHeight, y: capHeight)
        guard let z = unitZ().copy(using: &transform) else {
            fatalError("could not place the Z")
        }
        self.z = z
        let cursorCenter = left + capHeight * zWidth + gap + dotRadius
        stem = CGRect(
            x: cursorCenter - stemWidth / 2, y: baseline + stemBottom, width: stemWidth,
            height: capHeight * 0.64 - stemBottom)
        dot = CGRect(
            x: cursorCenter - dotRadius, y: baseline + capHeight * 0.86 - dotRadius,
            width: 2 * dotRadius, height: 2 * dotRadius)
    }
}

// MARK: - Icon Composer document

let iconCanvas: CGFloat = 1024

func number(_ value: CGFloat) -> String {
    String(format: "%.2f", value)
}

func hex(_ value: UInt32) -> String {
    String(format: "#%06X", value)
}

/// SVG path data, flipped into SVG's top-left coordinates.
func svgPathData(_ path: CGPath) -> String {
    var commands: [String] = []
    func point(_ point: CGPoint) -> String {
        "\(number(point.x)) \(number(iconCanvas - point.y))"
    }
    path.applyWithBlock { element in
        let points = element.pointee.points
        switch element.pointee.type {
        case .moveToPoint:
            commands.append("M\(point(points[0]))")
        case .addLineToPoint:
            commands.append("L\(point(points[0]))")
        case .addQuadCurveToPoint:
            commands.append("Q\(point(points[0])) \(point(points[1]))")
        case .addCurveToPoint:
            commands.append("C\(point(points[0])) \(point(points[1])) \(point(points[2]))")
        case .closeSubpath:
            commands.append("Z")
        @unknown default:
            fatalError("unexpected path element")
        }
    }
    return commands.joined(separator: " ")
}

func svg(_ body: String) -> String {
    let size = number(iconCanvas)
    return """
        <svg xmlns="http://www.w3.org/2000/svg" width="\(size)" height="\(size)" viewBox="0 0 \(size) \(size)">
          \(body)
        </svg>

        """
}

func colorComponents(_ value: UInt32) -> String {
    [16, 8, 0].map { String(format: "%.5f", CGFloat((value >> $0) & 0xff) / 255) }
        .joined(separator: ",") + ",1.00000"
}

func writeIconDocument(to directory: URL) throws {
    let document = directory.appendingPathComponent("Zedi.icon")
    let assets = document.appendingPathComponent("Assets")
    try? FileManager.default.removeItem(at: document)
    try FileManager.default.createDirectory(at: assets, withIntermediateDirectories: true)

    let monogram = Monogram(in: CGRect(x: 0, y: 0, width: iconCanvas, height: iconCanvas))
    let stem = monogram.stem
    let dot = monogram.dot
    for appearance in [light, dark] {
        try svg("<path fill=\"\(hex(appearance.ink))\" d=\"\(svgPathData(monogram.z))\"/>")
            .write(
                to: assets.appendingPathComponent("z-\(appearance.name).svg"), atomically: true,
                encoding: .utf8)
        try svg(
            """
            <rect fill="\(hex(appearance.accent))" x="\(number(stem.minX))" y="\(number(iconCanvas - stem.maxY))" width="\(number(stem.width))" height="\(number(stem.height))" rx="\(number(stem.width / 2))"/>
              <circle fill="\(hex(appearance.accent))" cx="\(number(dot.midX))" cy="\(number(iconCanvas - dot.midY))" r="\(number(dot.width / 2))"/>
            """
        ).write(
            to: assets.appendingPathComponent("cursor-\(appearance.name).svg"), atomically: true,
            encoding: .utf8)
    }

    // Tinted and clear icons are drawn from how light each layer is, so they
    // take the light-on-dark artwork; the dark-on-light Z would vanish.
    func layer(_ name: String, _ image: String) -> String {
        """
                {
                  "glass" : false,
                  "image-name-specializations" : [
                    { "value" : "\(image)-light.svg" },
                    { "appearance" : "dark", "value" : "\(image)-dark.svg" },
                    { "appearance" : "tinted", "value" : "\(image)-dark.svg" }
                  ],
                  "name" : "\(name)"
                }
        """
    }
    let json = """
        {
          "fill-specializations" : [
            { "value" : { "automatic-gradient" : "extended-srgb:\(colorComponents(light.backgroundTop))" } },
            { "appearance" : "dark", "value" : { "automatic-gradient" : "extended-srgb:\(colorComponents(dark.backgroundTop))" } }
          ],
          "groups" : [
            {
              "layers" : [
        \(layer("Cursor", "cursor")),
        \(layer("Z", "z"))
              ],
              "shadow" : { "kind" : "none", "opacity" : 0 },
              "specular" : false,
              "translucency" : { "enabled" : false, "value" : 0 }
            }
          ],
          "supported-platforms" : { "squares" : [ "macOS" ] }
        }

        """
    try json.write(
        to: document.appendingPathComponent("icon.json"), atomically: true, encoding: .utf8)
    print("wrote \(document.path)")
}

// MARK: - PNG icon for macOS releases before 26

/// macOS' continuous-corner icon shape. The curve coefficients are those of
/// Apple's continuous corners, in units of the corner radius.
func squircle(_ rect: CGRect, radius: CGFloat) -> CGPath {
    let corners: [(corner: CGPoint, along: CGVector, across: CGVector)] = [
        (CGPoint(x: rect.maxX, y: rect.maxY), CGVector(dx: -1, dy: 0), CGVector(dx: 0, dy: -1)),
        (CGPoint(x: rect.maxX, y: rect.minY), CGVector(dx: 0, dy: 1), CGVector(dx: -1, dy: 0)),
        (CGPoint(x: rect.minX, y: rect.minY), CGVector(dx: 1, dy: 0), CGVector(dx: 0, dy: 1)),
        (CGPoint(x: rect.minX, y: rect.maxY), CGVector(dx: 0, dy: -1), CGVector(dx: 1, dy: 0)),
    ]
    let path = CGMutablePath()
    for (index, (corner, along, across)) in corners.enumerated() {
        func at(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(
                x: corner.x + radius * (x * along.dx + y * across.dx),
                y: corner.y + radius * (x * along.dy + y * across.dy))
        }
        if index == 0 {
            path.move(to: at(1.52866483, 0))
        } else {
            path.addLine(to: at(1.52866483, 0))
        }
        path.addCurve(
            to: at(0.66993427, 0.06549600), control1: at(1.08849323, 0),
            control2: at(0.86840689, 0))
        path.addLine(to: at(0.63149399, 0.07491100))
        path.addCurve(
            to: at(0.07491176, 0.63149399), control1: at(0.37282392, 0.16905899),
            control2: at(0.16906013, 0.37282401))
        path.addLine(to: at(0.06549569, 0.66993493))
        path.addCurve(
            to: at(0, 1.52866483), control1: at(0, 0.86840701), control2: at(0, 1.08849299))
    }
    path.closeSubpath()
    return path
}

/// Renders the icon on macOS' legacy icon grid: an 824-point body with a
/// shadow on a 1024-point canvas.
func renderPNG(_ appearance: Appearance, pixels: Int, to url: URL) throws {
    guard
        let context = CGContext(
            data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
            space: sRGB, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else {
        fatalError("could not create a \(pixels) px bitmap")
    }
    let scale = CGFloat(pixels) / 1024
    context.scaleBy(x: scale, y: scale)

    let body = CGRect(x: 100, y: 100, width: 824, height: 824)
    let shape = squircle(body, radius: 185.4)
    // Shadow metrics are in device space, so they don't follow the scale.
    context.saveGState()
    context.setShadow(
        offset: CGSize(width: 0, height: -6 * scale), blur: 18 * scale,
        color: color(0x000000, 0.22))
    context.addPath(shape)
    context.setFillColor(color(appearance.backgroundBottom))
    context.fillPath()
    context.restoreGState()

    context.saveGState()
    context.addPath(shape)
    context.clip()
    guard
        let gradient = CGGradient(
            colorsSpace: sRGB,
            colors: [color(appearance.backgroundTop), color(appearance.backgroundBottom)]
                as CFArray,
            locations: nil)
    else {
        fatalError("could not create a gradient")
    }
    context.drawLinearGradient(
        gradient, start: CGPoint(x: body.midX, y: body.maxY),
        end: CGPoint(x: body.midX, y: body.minY), options: [])
    // A hairline of light along the top edge, as on Apple's icons.
    context.saveGState()
    context.clip(to: CGRect(x: 0, y: body.midY, width: 1024, height: body.height / 2))
    context.addPath(shape)
    context.setStrokeColor(color(0xFFFFFF, appearance.edgeHighlight))
    context.setLineWidth(5)
    context.strokePath()
    context.restoreGState()

    let monogram = Monogram(in: body)
    context.addPath(monogram.z)
    context.setFillColor(color(appearance.ink))
    context.fillPath()
    context.setFillColor(color(appearance.accent))
    context.addPath(
        CGPath(
            roundedRect: monogram.stem, cornerWidth: monogram.stem.width / 2,
            cornerHeight: monogram.stem.width / 2, transform: nil))
    context.addEllipse(in: monogram.dot)
    context.fillPath()
    context.restoreGState()

    guard let image = context.makeImage(),
        let destination = CGImageDestinationCreateWithURL(
            url as CFURL, UTType.png.identifier as CFString, 1, nil)
    else {
        fatalError("could not encode \(url.path)")
    }
    CGImageDestinationAddImage(destination, image, nil)
    guard CGImageDestinationFinalize(destination) else {
        fatalError("could not write \(url.path)")
    }
    print("wrote \(url.path)")
}

let directory = URL(fileURLWithPath: CommandLine.arguments.dropFirst().first ?? ".")
try writeIconDocument(to: directory)
try renderPNG(light, pixels: 512, to: directory.appendingPathComponent("app-icon-zedi.png"))
try renderPNG(light, pixels: 1024, to: directory.appendingPathComponent("app-icon-zedi@2x.png"))
