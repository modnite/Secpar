package com.pcremote.modes

import org.junit.Assert.assertEquals
import org.junit.Test

/** Android's Files says the same as the desktop's when an edit is refused or a delete is asked. */
class FilesEditTest {
    @Test fun `refused edits read as on the desktop`() {
        assertEquals("Changing files is turned off on this computer.", TransferHub.editProblem("fs.mkdir", "unsupported"))
        assertEquals("That could not be renamed. Something with that name is already there.", TransferHub.editProblem("fs.rename", "exists"))
        assertEquals("A folder cannot be moved into itself.", TransferHub.editProblem("fs.move", "into_itself"))
        assertEquals("That could not be deleted. It may be in use, or this computer's account cannot change it.", TransferHub.editProblem("fs.delete", "io"))
    }

    @Test fun `delete warning names folders`() {
        assertEquals("It is deleted for good on this computer, not put in its Recycle Bin or Trash.", deleteNote(1, 0))
        assertEquals("They are deleted for good on this computer, not put in its Recycle Bin or Trash. Everything inside the folders goes too.", deleteNote(3, 2))
    }

    @Test fun `picked banner, sizes and dates read as on the desktop`() {
        org.junit.Assert.assertEquals("3 picked · 1 folder · 2.3 MB", pickedText(3, 1, 2_411_724))
        org.junit.Assert.assertEquals("1 picked", pickedText(1, 0, 0))
        org.junit.Assert.assertEquals("2 picked · 2 folders", pickedText(2, 2, 0))
        org.junit.Assert.assertEquals("47.1 KB", Format.bytes(48_213))
        org.junit.Assert.assertEquals("700 MB", Format.bytes(734_003_200))
        org.junit.Assert.assertEquals("812 B", Format.bytes(812))
        org.junit.Assert.assertEquals("2026-11-12", isoDate(1_794_500_000))
    }
}
