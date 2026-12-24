package dev.blazer.files.logic

/**
 * Which colours a browser tree row draws its type icon and its name in
 * (`ui/TreeAdapter`).  Pure, so the choice is a unit test.
 *
 * Both take the colour of the row's layer (`GlassPalette.layerColor`); files
 * the same as folders.  The second and third lines (link target, size / date /
 * status) keep the secondary text colour and are not decided here.  A network
 * place that is unreachable or whose host key changed gets the DANGER icon AND
 * a dimmed name (the places' layer red is close to DANGER, so colour alone
 * would not tell it apart; its status line says why); one that is connecting
 * shows the layer colour dimmed on the icon.
 */
object TreeRowTint {

    data class Tint(val icon: Int, val name: Int)

    /** Alpha of a connecting place's icon and of an unreachable place's name. */
    const val CONNECTING_ALPHA = 0x99

    fun of(style: GlassPalette.Style, night: Boolean, depth: Int, placeState: NetStates.State? = null): Tint {
        val layer = GlassPalette.layerColor(GlassPalette.resolve(style, night), depth)
        val icon = when (placeState) {
            NetStates.State.UNREACHABLE, NetStates.State.HOST_KEY_CHANGED ->
                GlassPalette.tokensFor(GlassPalette.resolve(style, night)).danger
            NetStates.State.CONNECTING -> GlassPalette.withAlpha(layer, CONNECTING_ALPHA)
            else -> layer
        }
        val name = when (placeState) {
            NetStates.State.UNREACHABLE, NetStates.State.HOST_KEY_CHANGED -> GlassPalette.withAlpha(layer, CONNECTING_ALPHA)
            else -> layer
        }
        return Tint(icon, name)
    }
}
