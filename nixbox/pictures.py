"""Pictures that go to an assistant along with a question."""

import gi

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf, GLib  # noqa: E402

MOST = 5
SIDE = 2000  # pixels; assistants shrink larger ones anyway
HEAVY = 3_000_000  # bytes; Claude takes up to 5 MB, counted after encoding


# The last few cannot be opened; saying so beats pasting their name.
ENDINGS = {ending for known in GdkPixbuf.Pixbuf.get_formats() for ending in known.get_extensions()} | {"webp", "avif", "heic"}


class PictureError(Exception):
    pass


def is_picture(name):
    return "." in name and name.rpartition(".")[2].lower() in ENDINGS


def opened(data):
    loader = GdkPixbuf.PixbufLoader()
    try:
        try:
            loader.write(data)
        finally:
            loader.close()
    except GLib.Error as error:
        raise PictureError("This picture could not be read") from error
    if not loader.get_pixbuf():
        raise PictureError("This picture could not be read")
    return loader.get_pixbuf()


def ready(data):
    """A picture file of any kind as a PNG or JPEG of a size assistants take."""
    picture, photo = opened(data), data.startswith(b"\xff\xd8")
    fits = max(picture.get_width(), picture.get_height()) <= SIDE and len(data) <= HEAVY
    if fits and (data.startswith(b"\x89PNG") or (photo and (picture.get_option("orientation") or "1") == "1")):
        return data  # making it anew only takes time
    return packed(picture.apply_embedded_orientation(), photo)


def small(data, width=256, height=160):
    """The middle of a picture as a GdkPixbuf of just this size."""
    picture = opened(data).apply_embedded_orientation()
    scale = max(width / picture.get_width(), height / picture.get_height())
    made = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, picture.get_has_alpha(), 8, width, height)
    picture.scale(made, 0, 0, width, height, (width - picture.get_width() * scale) / 2, (height - picture.get_height() * scale) / 2,
                  scale, scale, GdkPixbuf.InterpType.BILINEAR)
    return made


def packed(picture, photo=False):
    """The same for a GdkPixbuf. Photos would only be huge as a PNG."""
    width, height = picture.get_width(), picture.get_height()
    if (longest := max(width, height)) > SIDE:
        picture = picture.scale_simple(max(1, width * SIDE // longest), max(1, height * SIDE // longest), GdkPixbuf.InterpType.BILINEAR)
    for kind, names, values in (("png", ["compression"], ["3"]), ("jpeg", ["quality"], ["85"]))[photo:]:
        done, data = picture.save_to_bufferv(kind, names, values)
        if done and len(data) <= HEAVY:
            break
    return bytes(data)
