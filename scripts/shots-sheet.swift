// Composes a before/after sheet: columns before and after, rows light and dark, each capture at half size.
// Usage: shots-sheet <out.png> <title> <before label> <after label> <before-light> <after-light> <before-dark> <after-dark>
import AppKit

let args = CommandLine.arguments
guard args.count == 9 else {
    FileHandle.standardError.write("usage: shots-sheet out.png title before after bl al bd ad\n".data(using: .utf8)!)
    exit(2)
}
let (outPath, title, columns) = (args[1], args[2], [args[3], args[4]])
// A missing capture becomes a labelled empty cell, so one failed launch still yields a sheet.
let images: [CGImage?] = args[5...8].map { path in
    guard let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil) else { return nil }
    return CGImageSourceCreateImageAtIndex(source, 0, nil)
}
let fallback = CGSize(width: 1440, height: 900)
let cell = images.compactMap { $0 }.reduce(CGSize.zero) {
    CGSize(width: max($0.width, CGFloat($1.width) / 2), height: max($0.height, CGFloat($1.height) / 2))
}
let size = cell == .zero ? fallback : cell
let (pad, header, caption): (CGFloat, CGFloat, CGFloat) = (24, 64, 36)
let width = Int(pad * 3 + size.width * 2)
let height = Int(header + (caption + size.height + pad) * 2)
guard let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                              space: CGColorSpace(name: CGColorSpace.sRGB)!,
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { exit(1) }
// Flip so y grows downward like the layout reads.
context.translateBy(x: 0, y: CGFloat(height))
context.scaleBy(x: 1, y: -1)
NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: true)
context.setFillColor(CGColor(gray: 0.93, alpha: 1))
context.fill(CGRect(x: 0, y: 0, width: width, height: height))

func text(_ string: String, at point: CGPoint, size: CGFloat, bold: Bool = false) {
    let font = bold ? NSFont.boldSystemFont(ofSize: size) : NSFont.systemFont(ofSize: size)
    (string as NSString).draw(at: point, withAttributes: [.font: font, .foregroundColor: NSColor(white: 0.13, alpha: 1)])
}

text(title, at: CGPoint(x: pad, y: 18), size: 24, bold: true)
for (row, theme) in ["light", "dark"].enumerated() {
    for column in 0..<2 {
        let x = pad + CGFloat(column) * (size.width + pad)
        let y = header + CGFloat(row) * (caption + size.height + pad)
        text("\(columns[column]) · \(theme)", at: CGPoint(x: x, y: y + 6), size: 18)
        let frame = CGRect(x: x, y: y + caption, width: size.width, height: size.height)
        if let image = images[row * 2 + column] {
            let scaled = CGSize(width: CGFloat(image.width) / 2, height: CGFloat(image.height) / 2)
            // Draw upright inside the flipped context.
            context.saveGState()
            context.translateBy(x: frame.minX, y: frame.minY + scaled.height)
            context.scaleBy(x: 1, y: -1)
            context.interpolationQuality = .high
            context.draw(image, in: CGRect(origin: .zero, size: scaled))
            context.restoreGState()
        } else {
            context.setStrokeColor(CGColor(gray: 0.6, alpha: 1))
            context.stroke(frame, width: 2)
            text("capture failed", at: CGPoint(x: frame.midX - 70, y: frame.midY - 12), size: 20)
        }
    }
}
NSGraphicsContext.current = nil
guard let sheet = context.makeImage(),
      let destination = CGImageDestinationCreateWithURL(URL(fileURLWithPath: outPath) as CFURL, "public.png" as CFString, 1, nil)
else { exit(1) }
CGImageDestinationAddImage(destination, sheet, nil)
exit(CGImageDestinationFinalize(destination) ? 0 : 1)
