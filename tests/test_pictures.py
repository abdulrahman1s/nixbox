import unittest

try:
    from gi.repository import GdkPixbuf

    from app_updates import pictures
except (ImportError, ValueError):
    pictures = None


@unittest.skipUnless(pictures, "GTK is only there in the built app")
class PicturesTest(unittest.TestCase):
    def picture(self, width, height, kind="png"):
        made = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, True, 8, width, height)
        made.fill(0x3366FFFF)
        return made.save_to_bufferv(kind, [], [])[1]

    def size(self, data):
        loader = GdkPixbuf.PixbufLoader()
        loader.write(data)
        loader.close()
        return loader.get_pixbuf().get_width(), loader.get_pixbuf().get_height()

    def test_large_ones_shrink(self):
        self.assertEqual(self.size(pictures.ready(self.picture(4000, 1000))), (2000, 500))
        self.assertEqual(self.size(pictures.ready(self.picture(300, 200, "jpeg"))), (300, 200))

    def test_fitting_ones_stay_as_they_are(self):
        for kind in ("png", "jpeg"):
            data = self.picture(300, 200, kind)
            self.assertEqual(pictures.ready(data), data)
        self.assertEqual(self.size(pictures.ready(self.picture(30, 20, "bmp"))), (30, 20))

    def test_small(self):
        for width, height in ((4000, 1000), (10, 900), (1, 1)):
            made = pictures.small(self.picture(width, height))
            self.assertEqual((made.get_width(), made.get_height(), tuple(made.get_pixels()[:3])), (256, 160, (0x33, 0x66, 0xFF)))

    def test_names(self):
        self.assertEqual([pictures.is_picture(name) for name in ("Shot.PNG", "a.jpg", "a.txt", "png", "")], [True, True, False, False, False])

    def test_no_picture(self):
        for data in (b"", b"hello", self.picture(300, 200)[:40]):
            with self.assertRaises(pictures.PictureError):
                pictures.ready(data)
