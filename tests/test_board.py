import unittest

try:
    import gi
    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from app_updates import board
except (ImportError, ValueError):
    board = None


@unittest.skipUnless(board, "GTK is only there in the built app")
class GroupTest(unittest.TestCase):
    def test_largest_first_in_groups(self):
        sizes = [500, 20e6, 1e6, 9e6, 300e6, 0]
        pieces = [board.Piece(str(size), str(size), size, False) for size in sizes] + [board.Piece("b", "b", 0, True)]
        found = {group.title: [piece.size for piece in group.pieces] for group in board.grouped(pieces)}
        self.assertEqual(found, {"Big": [300e6, 20e6], "Medium": [9e6, 1e6], "Small": [500, 0], "Built here": [0]})

    def test_empty_groups_are_left_out(self):
        self.assertEqual(board.grouped([]), [])
        self.assertEqual([group.title for group in board.grouped([board.Piece("a", "a", 5, False)])], ["Small"])


if __name__ == "__main__":
    unittest.main()
