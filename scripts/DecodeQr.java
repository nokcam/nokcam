import com.google.zxing.*;
import com.google.zxing.common.HybridBinarizer;
import com.google.zxing.qrcode.QRCodeReader;
import javax.imageio.ImageIO;
import java.awt.image.BufferedImage;
import java.io.File;
import java.util.Map;

/**
 * Декодирует QR сопряжения из PNG-скриншота шторки nokcam (1080x2400).
 * Вызывается из scripts/lab-auto-pair.py с classpath на com.google.zxing:core:3.5.3.
 * Двукратное увеличение нужно, чтобы ZXing стабильно читал плотные QR (85x85 модулей).
 */
public class DecodeQr {
    static class ImageSource extends LuminanceSource {
        private final byte[] pixels;
        private final int w;

        ImageSource(BufferedImage img) {
            super(img.getWidth(), img.getHeight());
            w = img.getWidth();
            int h = img.getHeight();
            pixels = new byte[w * h];
            for (int y = 0; y < h; y++) {
                for (int x = 0; x < w; x++) {
                    int rgb = img.getRGB(x, y);
                    int r = (rgb >> 16) & 0xff, g = (rgb >> 8) & 0xff, b = rgb & 0xff;
                    pixels[y * w + x] = (byte) ((r * 299 + g * 587 + b * 114) / 1000);
                }
            }
        }

        @Override public byte[] getRow(int y, byte[] row) {
            if (row == null || row.length < w) row = new byte[w];
            System.arraycopy(pixels, y * w, row, 0, w);
            return row;
        }

        @Override public byte[] getMatrix() { return pixels.clone(); }
    }

    public static void main(String[] args) throws Exception {
        BufferedImage full = ImageIO.read(new File(args[0]));
        BufferedImage crop = full.getSubimage(270, 1305, 540, 540);
        BufferedImage big = new BufferedImage(1080, 1080, BufferedImage.TYPE_BYTE_GRAY);
        big.createGraphics().drawImage(crop.getScaledInstance(1080, 1080, java.awt.Image.SCALE_FAST), 0, 0, null);
        BinaryBitmap bmp = new BinaryBitmap(new HybridBinarizer(new ImageSource(big)));
        Result res = new QRCodeReader().decode(bmp, Map.of(DecodeHintType.TRY_HARDER, Boolean.TRUE));
        System.out.println(res.getText());
    }
}
