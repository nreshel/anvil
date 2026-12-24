import Foundation
import SwiftUI
import UIKit

/// The photos you send, kept as files beside your chats: a chat names them,
/// so the chats themselves stay small. Each is made smaller first: a model
/// that sees reads a picture at a few hundred pixels, and a phone's 12
/// megapixels would only take memory and time.
enum Photos {
    static let folder = Folders.anvil.appendingPathComponent("photos", isDirectory: true)
    /// The longest side, in pixels, as it's kept and sent.
    static let side: CGFloat = 1024

    /// The photo, smaller, as a JPEG file, kept: its name. Nil if it can't be.
    static func keep(_ image: UIImage) -> String? {
        guard let data = jpeg(image) else {
            return nil
        }
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let name = UUID().uuidString + ".jpg"
        do {
            try data.write(to: folder.appendingPathComponent(name), options: [.atomic, .completeFileProtection])
            return name
        } catch {
            return nil
        }
    }

    /// A picture's file, from the library or the camera, kept: its name.
    static func keep(data: Data) -> String? {
        UIImage(data: data).flatMap(keep)
    }

    /// At most `side` pixels on its longest side, upright, as a JPEG file.
    /// HEIC and the rest become JPEG: what llama.cpp reads.
    static func jpeg(_ image: UIImage) -> Data? {
        let size = image.size
        let scale = min(1, side / max(size.width, size.height, 1))
        let target = CGSize(width: (size.width * scale).rounded(), height: (size.height * scale).rounded())
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = true
        let drawn = UIGraphicsImageRenderer(size: target, format: format).image { _ in
            image.draw(in: CGRect(origin: .zero, size: target))
        }
        return drawn.jpegData(compressionQuality: 0.85)
    }

    /// The file of a kept photo, to send.
    static func data(_ name: String) -> Data? {
        try? Data(contentsOf: folder.appendingPathComponent(name))
    }

    static func image(_ name: String) -> UIImage? {
        UIImage(contentsOfFile: folder.appendingPathComponent(name).path)
    }

    /// Photos no chat names any more.
    static func forget(_ names: [String]) {
        for name in names {
            try? FileManager.default.removeItem(at: folder.appendingPathComponent(name))
        }
    }
}

/// A kept photo, small: in your message and in the box before you send it.
struct PhotoThumb: View {
    let name: String
    var side: CGFloat = 64
    /// Takes it out of the message you're writing.
    var remove: (() -> Void)?

    var body: some View {
        ZStack(alignment: .topTrailing) {
            Group {
                if let image = Photos.image(name) {
                    Image(uiImage: image)
                        .resizable()
                        .scaledToFill()
                } else {
                    Image(systemName: "photo")
                        .foregroundStyle(Anvil.text3)
                }
            }
            .frame(width: side, height: side)
            .background(Anvil.raised)
            .clipShape(RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(Anvil.border))
            .accessibilityLabel("Photo")
            if let remove {
                Button(action: remove) {
                    Image(systemName: "xmark")
                        .font(.system(size: 9, weight: .bold))
                        .foregroundStyle(Anvil.text)
                        .frame(width: 20, height: 20)
                        .background(Anvil.surface, in: Circle())
                        .overlay(Circle().stroke(Anvil.borderStrong))
                }
                .offset(x: 6, y: -6)
                .accessibilityLabel("Remove photo")
            }
        }
    }
}

/// The camera, to take a photo to send. `taken` hears the photo, or nil if
/// you cancelled: either way, it's done.
struct Camera: UIViewControllerRepresentable {
    let taken: (UIImage?) -> Void

    func makeUIViewController(context: Context) -> UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ picker: UIImagePickerController, context: Context) {}

    func makeCoordinator() -> Coordinator {
        Coordinator(self)
    }

    final class Coordinator: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
        let camera: Camera

        init(_ camera: Camera) {
            self.camera = camera
        }

        func imagePickerController(
            _ picker: UIImagePickerController, didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
        ) {
            camera.taken(info[.originalImage] as? UIImage)
        }

        func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
            camera.taken(nil)
        }
    }
}
