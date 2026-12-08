package com.crosspaste.paste

import com.crosspaste.paste.item.UrlPasteItem
import com.crosspaste.paste.item.clear
import com.crosspaste.paste.item.clearRenderingFiles
import com.crosspaste.path.UserDataPathProvider

fun PasteData.clear(userDataPathProvider: UserDataPathProvider) {
    val pasteCoordinate = getPasteCoordinate()
    (pasteAppearItem as? UrlPasteItem)?.clearRenderingFiles(
        pasteCoordinate = pasteCoordinate,
        userDataPathProvider = userDataPathProvider,
    )
    pasteAppearItem?.clear(
        userDataPathProvider = userDataPathProvider,
        ownerCoordinate = pasteCoordinate,
    )
    pasteCollection.clear(
        userDataPathProvider = userDataPathProvider,
        ownerCoordinate = pasteCoordinate,
    )
    userDataPathProvider.deletePasteDirectories(this)
}
