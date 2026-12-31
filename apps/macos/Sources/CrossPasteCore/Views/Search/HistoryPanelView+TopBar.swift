import AppKit
import CrossPasteFFI
import SwiftUI

struct TagChipFramePreferenceKey: PreferenceKey {
    static var defaultValue: [Int64: CGRect] = [:]
    static func reduce(value: inout [Int64: CGRect], nextValue: () -> [Int64: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { _, new in new })
    }
}

struct SearchFieldFramePreferenceKey: PreferenceKey {
    static var defaultValue: CGRect = .zero
    static func reduce(value: inout CGRect, nextValue: () -> CGRect) {
        let next = nextValue()
        if next != .zero {
            value = next
        }
    }
}

/// Clickable keyboard-cap button matching Kotlin `KeyboardView.kt` (`surfaceContainerHighest` fill,
/// `1pt outlineVariant` border, `onSurface` bold monospaced label).
private struct QuickPasteKeycapButton: View {
    let label: String
    let isMonospace: Bool
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        Button(action: action) {
            Text(label)
                .font(
                    isMonospace
                        ? .system(size: 13, weight: .bold, design: .monospaced)
                        : theme.font(size: 13, weight: .bold)
                )
                .foregroundStyle(theme.onSurface)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(
                    shape.fill(theme.surfaceContainerHighest)
                        .overlay(
                            shape.fill(isHovered ? theme.onSurface.opacity(0.06) : Color.clear)
                        )
                )
                .clipShape(shape)
                .overlay(
                    shape.strokeBorder(theme.outlineVariant, lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            isHovered = hovering
        }
        .help("Paste selected item")
    }
}

/// Top-bar icon button matching Kotlin `GeneralIconButton` (`transparent` idle container,
/// `primary` icon tint, subtle rounded hover highlight).
private struct TopBarIconButton: View {
    let icon: CrossPasteIcon
    let iconSize: CGFloat
    let buttonSize: CGFloat
    let helpText: String
    let isKeyboardHighlighted: Bool
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 6, style: .continuous)
        Button(action: action) {
            CrossPasteIconView(icon, size: iconSize)
                .foregroundStyle(theme.primary)
                .frame(width: buttonSize, height: buttonSize)
                .background(
                    shape.fill(isHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                )
                .contentShape(shape)
        }
        .buttonStyle(.plain)
        .keyboardHighlightRing(visible: isKeyboardHighlighted, outset: 0, cornerRadius: 6)
        .onHover { hovering in
            isHovered = hovering
        }
        .help(helpText)
    }
}

/// Trailing `+` button in the tag bar, matching Kotlin `AddTagChip` (`AssistChip` with transparent
/// container, no border, `32pt` capsule height, and `primary` add icon).
private struct AddTagChipButton: View {
    let isHighlighted: Bool
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            CrossPasteIconView(.add, size: 16)
                .foregroundStyle(theme.primary)
                .padding(.horizontal, 12)
                .frame(minWidth: SearchWindowMetrics.tagAddChipMinWidth)
                .frame(height: SearchWindowMetrics.tagChipHeight)
                .background(
                    Capsule()
                        .fill(isHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                )
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .keyboardHighlightRing(visible: isHighlighted)
        .onHover { hovering in
            isHovered = hovering
        }
        .help("New tag")
    }
}

// MARK: - Top Bar (64 pt, matching SideSearchInputView.kt)

extension HistoryPanelView {
    func topBar(theme: CrossPasteTheme) -> some View {
        GeometryReader { geo in
            let layout = SearchWindowMetrics.topBarColumnWidths(forWindowWidth: geo.size.width)

            HStack(spacing: 0) {
                leftRegion(theme: theme, availableWidth: max(0, layout.sideWidth - 32))
                    .padding(.leading, 32)
                    .frame(width: layout.sideWidth, height: SearchWindowMetrics.topBarHeight, alignment: .leading)
                    .clipped()

                centerSearchField(theme: theme)
                    .frame(width: layout.searchWidth, height: SearchWindowMetrics.topBarHeight)

                rightRegion(theme: theme)
                    .padding(.trailing, 32)
                    .frame(width: layout.sideWidth, height: SearchWindowMetrics.topBarHeight, alignment: .leading)
            }
            .frame(width: geo.size.width, height: SearchWindowMetrics.topBarHeight)
        }
        .frame(maxWidth: .infinity)
        .frame(height: SearchWindowMetrics.topBarHeight)
        .zIndex(10)
    }

    private func leftRegion(theme: CrossPasteTheme, availableWidth: CGFloat) -> some View {
        let unavailableReason: String? = {
            if case let .unavailable(reason) = store.syncStatus {
                return reason
            }
            return nil
        }()
        let hasWarning = unavailableReason != nil
        let showWarningLabel = availableWidth >= 340
        let compactQuickPaste = hasWarning && availableWidth < 230

        return HStack(spacing: 8) {
            if let appName = previousAppName, !appName.isEmpty {
                Text("\(localeStore.t("paste_to")) \(appName)")
                    .font(theme.font(size: 14, weight: .bold))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .layoutPriority(0)

                quickPasteView(theme: theme, compact: compactQuickPaste)
                    .layoutPriority(1)
            }

            Spacer(minLength: 4)

            if showTutorialButton {
                TutorialButton(localeStore: localeStore, action: onOpenTutorial)
                    .padding(.trailing, 18)
                    .fixedSize()
                    .layoutPriority(2)
            }

            if let reason = unavailableReason {
                syncUnavailableIndicator(
                    theme: theme,
                    reason: reason,
                    showLabel: showWarningLabel
                )
                .padding(.trailing, showWarningLabel ? 14 : 8)
                .fixedSize()
                .layoutPriority(2)
            }
        }
    }

    private func syncUnavailableIndicator(
        theme: CrossPasteTheme,
        reason: String,
        showLabel: Bool
    ) -> some View {
        ZStack {
            if showLabel {
                HStack(spacing: 4) {
                    CrossPasteIconView(.warning, size: 14)
                        .foregroundStyle(theme.warningColor)
                    Text(localeStore.t("sync_status_disconnected"))
                        .font(theme.font(size: 11, weight: .medium))
                        .foregroundStyle(theme.warningOnContainer)
                        .lineLimit(1)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(theme.warningContainer)
                .clipShape(Capsule())
            } else {
                CrossPasteIconView(.warning, size: 14)
                    .foregroundStyle(theme.warningColor)
                    .frame(width: 24, height: 24)
                    .background(theme.warningContainer)
                    .clipShape(Circle())
            }
        }
        .help("\(localeStore.t("sync_status_disconnected")): \(reason)")
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isImage)
        .accessibilityIdentifier("SyncUnavailableIndicator")
        .accessibilityLabel(localeStore.t("sync_status_disconnected"))
        .accessibilityValue(reason)
    }

    /// 1:1 port of Kotlin `QuickPasteView.kt` + `KeyboardView.kt`: clickable keycaps `↵` / `Double-click`.
    private func quickPasteView(theme: CrossPasteTheme, compact: Bool = false) -> some View {
        HStack(spacing: 8) {
            QuickPasteKeycapButton(label: "↵", isMonospace: true) {
                pasteCurrentSelection(mode: .default)
            }
            if !compact {
                Text("/")
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                QuickPasteKeycapButton(label: localeStore.t("double_click"), isMonospace: false) {
                    pasteCurrentSelection(mode: .default)
                }
            }
        }
        .fixedSize()
    }

    private func centerSearchField(theme: CrossPasteTheme) -> some View {
        let isFocused = store.focusedZone == .searchInput
        let shape = RoundedRectangle(cornerRadius: 8, style: .continuous)
        let onSurfaceNS = NSColor(argb: theme.palette.scheme.onSurface)
        let primaryNS = NSColor(argb: theme.palette.scheme.primary)

        return HStack(spacing: 8) {
            CrossPasteIconView(.search, size: 20)
                .foregroundStyle(theme.primary)

            IMESearchField(
                text: Binding(
                    get: { store.searchText },
                    set: { store.updateSearchText($0) }
                ),
                placeholder: localeStore.t("search_clipboard"),
                focusToken: focusToken,
                isFocused: isFocused,
                textColor: onSurfaceNS,
                placeholderColor: onSurfaceNS.withAlphaComponent(0.5),
                cursorColor: primaryNS,
                onFocusChanged: { focused in
                    if focused && store.focusedZone != .searchInput {
                        store.focusZone(.searchInput)
                    }
                },
                onCaretAtEndChanged: { atEnd in
                    store.isSearchCaretAtEnd = atEnd
                },
                onCommand: handleKeyCommand
            )
            .frame(height: 24)

            if !store.searchText.isEmpty {
                Button {
                    store.clearSearch()
                } label: {
                    CrossPasteIconView(.close, size: 16)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(width: 24, height: 24)
                        .contentShape(Circle())
                }
                .buttonStyle(.plain)
                .help("Clear search")
            }

            typeFilterTrigger
        }
        .padding(.leading, 12)
        .padding(.trailing, 6)
        .frame(height: 40)
        .background(theme.surfaceContainerHighest)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(isFocused ? theme.primary : theme.secondary)
                .frame(height: isFocused ? 2 : 1)
        }
        .clipShape(shape)
        .background(
            GeometryReader { geo in
                Color.clear.preference(
                    key: SearchFieldFramePreferenceKey.self,
                    value: geo.frame(in: .named("SearchWindowSpace"))
                )
            }
        )
    }

    private var typeFilterTrigger: some View {
        TopBarIconButton(
            icon: SearchWindowMetrics.icon(for: store.selectedKind),
            iconSize: 20,
            buttonSize: 32,
            helpText: store.selectedKind.map { "Filter: \(SearchWindowMetrics.defaultTypeTitle(for: $0))" } ?? "Filter by type",
            isKeyboardHighlighted: store.focusedZone == .typeFilter && !store.isTypeMenuOpen
        ) {
            onOpenTypeMenu(searchFieldFrame)
        }
    }

    // MARK: - Right Region: Tag Bar + Cancel Cut Pill + Settings Button

    private func rightRegion(theme: CrossPasteTheme) -> some View {
        HStack(spacing: 14) {
            tagBarScrollView
                .frame(maxWidth: .infinity, alignment: .leading)

            if store.pendingCutPasteId != nil {
                cancelCutPill(theme: theme)
            }

            settingsButton
        }
        .padding(.leading, 14)
    }

    private var tagBarScrollView: some View {
        let isTagBarFocused = store.focusedZone == .tagBar && !store.isEditingTag
        let highlightIndex = min(store.highlightedTagIndex, store.tags.count)
        let highlightedTagId = highlightIndex < store.tags.count ? store.tags[highlightIndex].id : nil
        let highlightedScrollTarget = highlightedTagId.map { "tag-\($0)" } ?? "tag-add"

        return ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(tagDragState.displayList, id: \.id) { tag in
                        Group {
                            if store.editingTagId == tag.id {
                                EditableTagChipView(
                                    initialName: tag.name,
                                    color: tag.color,
                                    onSubmit: { submitted in
                                        store.commitTagRename(tagId: tag.id, name: submitted)
                                    },
                                    onCancel: {
                                        store.cancelTagEditing(restorePasteListFocus: true)
                                    }
                                )
                            } else {
                                TagChipPillView(
                                    tag: tag,
                                    isSelected: store.selectedTagId == tag.id,
                                    isHighlighted: isTagBarFocused && tag.id == highlightedTagId,
                                    isDragging: tagDragState.isDragging(tag.id),
                                    dragOffsetX: tagDragState.dragOffsetX,
                                    renameTitle: localeStore.t("rename"),
                                    deleteTitle: localeStore.t("delete"),
                                    onTap: {
                                        store.toggleTagFilter(tag.id)
                                        store.focusZone(.pasteList)
                                    },
                                    onDoubleTap: {
                                        store.startEditingTag(tag.id)
                                    },
                                    onRename: {
                                        store.startEditingTag(tag.id)
                                    },
                                    onSelectColor: { color in
                                        store.updateTagColor(tagId: tag.id, color: color)
                                    },
                                    onDelete: {
                                        store.deleteTag(tagId: tag.id)
                                    },
                                    onDragChanged: { deltaX, isStart in
                                        if isStart {
                                            tagDragState.startDrag(tagId: tag.id, initialDriftX: deltaX)
                                        } else {
                                            tagDragState.handleDragMove(deltaX: deltaX, framesById: tagFramesById)
                                        }
                                    },
                                    onDragEnded: {
                                        if let newOrder = tagDragState.finalizeDrag(persisted: store.tags) {
                                            store.reorderTags(orderedIds: newOrder)
                                        }
                                    },
                                    onDragCancelled: {
                                        tagDragState.cancelDrag(persisted: store.tags)
                                    }
                                )
                            }
                        }
                        .id("tag-\(tag.id)")
                    }

                    if let draft = store.draftNewTag {
                        EditableTagChipView(
                            initialName: draft.name,
                            color: draft.color,
                            onSubmit: { submitted in
                                store.commitNewTag(name: submitted)
                            },
                            onCancel: {
                                store.cancelTagEditing(restorePasteListFocus: true)
                            }
                        )
                        .id("tag-new-\(draft.sortOrder)")
                    }

                    AddTagChipButton(
                        isHighlighted: isTagBarFocused && highlightIndex == store.tags.count
                    ) {
                        store.startCreatingTag()
                    }
                    .id("tag-add")
                }
                .padding(.horizontal, 4)
                .padding(.vertical, 4)
            }
            .coordinateSpace(name: "TagBarSpace")
            .onPreferenceChange(TagChipFramePreferenceKey.self) { frames in
                tagFramesById = frames
            }
            .onChange(of: store.focusedZone) { _, newZone in
                if newZone == .tagBar && !store.isEditingTag {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo(highlightedScrollTarget)
                    }
                }
            }
            .onChange(of: store.highlightedTagIndex) { _, _ in
                if store.focusedZone == .tagBar && !store.isEditingTag {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo(highlightedScrollTarget)
                    }
                }
            }
            .onChange(of: store.draftNewTag) { _, newDraft in
                if let newDraft {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo("tag-new-\(newDraft.sortOrder)", anchor: .trailing)
                    }
                }
            }
            .onChange(of: store.editingTagId) { _, newId in
                if let newId {
                    withAnimation(.easeOut(duration: 0.12)) {
                        proxy.scrollTo("tag-\(newId)")
                    }
                }
            }
        }
    }

    /// 1:1 port of Kotlin `SideSearchInputView.kt` Cancel Cut pill (`height = 20`, radius `4`).
    private func cancelCutPill(theme: CrossPasteTheme) -> some View {
        Button {
            store.cancelCut()
        } label: {
            HStack(spacing: 6) {
                CrossPasteIconView(.undo, size: 14)
                Text(localeStore.t("cancel_cut"))
                    .font(theme.font(size: 11, weight: .medium))
            }
            .foregroundStyle(theme.onPrimary)
            .padding(.horizontal, 8)
            .frame(height: 20)
            .background(theme.primary)
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
        }
        .buttonStyle(.plain)
        .help("Restore cut clipboard item")
    }

    private var settingsButton: some View {
        TopBarIconButton(
            icon: .settings,
            iconSize: 20,
            buttonSize: 32,
            helpText: "Settings",
            isKeyboardHighlighted: store.focusedZone == .settings,
            action: onOpenSettings
        )
    }
}
