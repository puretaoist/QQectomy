/// 对齐 Telegram Android `ContactsActivity.java` 的联系人与小群页（Tab 1）：
/// - 顶栏原地展开搜索 + 排序切换（按活跃/收藏 或 按名称），避免重复按钮与常驻搜索框占高
/// - 全部联系人与小群装入分组圆角 `TelegramTileGroup` 卡片，P2P 已直连好友显示在线绿点与实时 RTT
/// - 星标联系人置顶分组、多关键词高亮匹配、右下角 Telegram 悬浮圆角添加按钮（搜索态自动淡出）
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/chat_search_bar.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';
import '../widgets/tg_popup_menu.dart';

enum _ContactSort { status, name }

class ContactsPage extends ConsumerStatefulWidget {
  const ContactsPage({
    super.key,
    required this.onOpenConversation,
    required this.onAddDirect,
    required this.onCreateGroup,
    this.bottomReserve = 80,
  });

  final ValueChanged<String> onOpenConversation;
  final VoidCallback onAddDirect;
  final VoidCallback onCreateGroup;
  final double bottomReserve;

  @override
  ConsumerState<ContactsPage> createState() => _ContactsPageState();
}

class _ContactsPageState extends ConsumerState<ContactsPage> {
  bool _searchOpen = false;
  _ContactSort _sort = _ContactSort.status;
  final TextEditingController _search = TextEditingController();
  final FocusNode _focus = FocusNode();
  String _query = '';

  @override
  void dispose() {
    _search.dispose();
    _focus.dispose();
    super.dispose();
  }

  void _toggleSearch(bool open) {
    setState(() {
      _searchOpen = open;
      if (!open) {
        _query = '';
        _search.clear();
      }
    });
    if (open) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _focus.requestFocus();
      });
    } else {
      _focus.unfocus();
    }
  }

  bool _matchesAll(List<String> tokens, String haystack) {
    if (tokens.isEmpty) return true;
    final lower = haystack.toLowerCase();
    return tokens.every(lower.contains);
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final tokens = splitSearchTokens(_query);
    final q = _query.trim();

    final filteredContacts = ctrl.contacts.where((c) {
      return _matchesAll(
        tokens,
        '${c.name} ${c.localAlias} ${c.publicName} ${c.email ?? ''} ${c.pubkeyHex ?? ''}',
      );
    }).toList();

    filteredContacts.sort((a, b) {
      if (_sort == _ContactSort.status) {
        if (a.favorite != b.favorite) return a.favorite ? -1 : 1;
        final aP2p = ctrl.p2pStatus.isPeerConnected(a.pubkeyHex);
        final bP2p = ctrl.p2pStatus.isPeerConnected(b.pubkeyHex);
        if (aP2p != bP2p) return aP2p ? -1 : 1;
        if (a.isBlocked != b.isBlocked) return a.isBlocked ? 1 : -1;
      }
      return a.name.toLowerCase().compareTo(b.name.toLowerCase());
    });

    final favorites = q.isEmpty && _sort == _ContactSort.status
        ? filteredContacts.where((c) => c.favorite).toList(growable: false)
        : const <EchoContact>[];
    final regularContacts = favorites.isEmpty
        ? filteredContacts
        : filteredContacts.where((c) => !c.favorite).toList(growable: false);

    final groups = ctrl.acceptedConversations
        .where((c) => c.kind == ConversationKind.group)
        .where((g) => _matchesAll(tokens, g.title))
        .toList();

    final hlBg = TelegramColors.accent.withValues(
      alpha: TelegramColors.isDark ? 0.34 : 0.22,
    );

    Widget buildContactRow(EchoContact c) {
      final peer = ctrl.p2pStatus.peerStatus(c.pubkeyHex);
      final p2pOnline = peer != null && peer.connected;
      final subtitle = p2pOnline
          ? (peer.rttMs != null ? 'P2P 直连 · ${peer.rttMs}ms' : 'P2P 直连')
          : [
              c.trustLabel,
              if (c.muted) '已静音',
              if (!c.hasNostr && c.hasEmail) c.email!,
            ].join(' · ');

      final avatar = Stack(
        clipBehavior: Clip.none,
        children: <Widget>[
          TelegramAvatar(
            name: c.name,
            size: 44,
            corners: prefs.avatarCorners,
            imagePath: c.avatarPath,
          ),
          if (p2pOnline)
            Positioned(
              right: -1,
              bottom: -1,
              child: Container(
                width: 13,
                height: 13,
                decoration: BoxDecoration(
                  color: TelegramColors.online,
                  shape: BoxShape.circle,
                  border: Border.all(
                    color: TelegramColors.isDark
                        ? TelegramColors.bgHeader
                        : TelegramColors.bgSidebar,
                    width: 2,
                  ),
                ),
              ),
            ),
        ],
      );

      final titleWidget = Row(
        children: <Widget>[
          Flexible(
            child: q.isEmpty
                ? Text(
                    c.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 15.5,
                      fontWeight: FontWeight.w600,
                      color: c.isBlocked
                          ? TelegramColors.textMuted
                          : TelegramColors.textPrimary,
                    ),
                  )
                : Text.rich(
                    TextSpan(
                      children: buildHighlightSpans(
                        text: c.name,
                        query: q,
                        baseStyle: TextStyle(
                          fontSize: 15.5,
                          fontWeight: FontWeight.w600,
                          color: c.isBlocked
                              ? TelegramColors.textMuted
                              : TelegramColors.textPrimary,
                        ),
                        highlightBg: hlBg,
                        highlightFg: TelegramColors.textPrimary,
                      ),
                    ),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
          ),
          if (c.isBot) ...<Widget>[
            const SizedBox(width: 5),
            const TgBotBadge(compact: true),
          ],
          if (c.favorite) ...<Widget>[
            const SizedBox(width: 4),
            Icon(
              Icons.star_rounded,
              size: 15,
              color: TelegramColors.accent,
            ),
          ],
          if (c.muted) ...<Widget>[
            const SizedBox(width: 4),
            Icon(
              Icons.notifications_off_outlined,
              size: 14,
              color: TelegramColors.textMuted,
            ),
          ],
        ],
      );

      return TgUserRow(
        compact: true,
        leading: avatar,
        title: c.name,
        titleWidget: titleWidget,
        subtitle: subtitle,
        subtitleColor: p2pOnline ? TelegramColors.online : null,
        trailing: TgPopupMenuButton(
          tooltip: '联系人操作',
          size: 36,
          width: 196,
          icon: Icon(
            Icons.more_horiz_rounded,
            size: 19,
            color: TelegramColors.textMuted,
          ),
          itemBuilder: (_) => <TgPopupMenuItem>[
            TgPopupMenuItem(
              icon: Icons.edit_outlined,
              label: '修改本地备注名',
              onTap: () => _onContactAction(context, ctrl, c, 'alias'),
            ),
            TgPopupMenuItem(
              icon: c.favorite ? Icons.star_rounded : Icons.star_border_rounded,
              label: c.favorite ? '取消星标' : '设为星标联系人',
              onTap: () => _onContactAction(context, ctrl, c, 'favorite'),
            ),
            TgPopupMenuItem(
              icon: c.muted
                  ? Icons.notifications_active_outlined
                  : Icons.notifications_off_outlined,
              label: c.muted ? '取消静音' : '静音通知',
              onTap: () => _onContactAction(context, ctrl, c, 'mute'),
            ),
            TgPopupMenuItem(
              icon: Icons.block_rounded,
              label: c.isBlocked ? '取消拉黑' : '拉黑该联系人',
              onTap: () => _onContactAction(context, ctrl, c, 'block'),
            ),
            TgPopupMenuItem(
              icon: Icons.delete_outline_rounded,
              label: '删除本地联系人',
              danger: true,
              dividerBefore: true,
              onTap: () => _onContactAction(context, ctrl, c, 'delete'),
            ),
          ],
        ),
        onTap: () => widget.onOpenConversation(c.id),
      );
    }

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: Stack(
        children: <Widget>[
          Column(
            children: <Widget>[
              TgActionBar(
                topInset: topInset,
                title: '联系人',
                subtitle: '${ctrl.contacts.length} 位联系人 · ${groups.length} 个小群',
                searching: _searchOpen,
                searchController: _search,
                searchFocus: _focus,
                searchHint: '搜索备注、昵称、npub 或邮箱',
                onSearchChanged: (v) => setState(() => _query = v),
                onSearchCleared: () => setState(() => _query = ''),
                onExitSearch: () => _toggleSearch(false),
                actions: <Widget>[
                  TgActionBar.iconButton(
                    icon: Icons.search_rounded,
                    tooltip: '搜索联系人',
                    onPressed: () => _toggleSearch(true),
                  ),
                  TgActionBar.iconButton(
                    icon: _sort == _ContactSort.status
                        ? Icons.sort_by_alpha_rounded
                        : Icons.bolt_rounded,
                    tooltip: _sort == _ContactSort.status
                        ? '切换为按名称排序'
                        : '切换为按在线与星标排序',
                    onPressed: () => setState(() {
                      _sort = _sort == _ContactSort.status
                          ? _ContactSort.name
                          : _ContactSort.status;
                    }),
                  ),
                ],
              ),
              if (!prefs.disableDividers) const Divider(),
              Expanded(
                child: ListView(
                  padding: EdgeInsets.only(
                    top: 10,
                    bottom: widget.bottomReserve + 64,
                  ),
                  children: <Widget>[
                    if (q.isEmpty)
                      TelegramTileGroup(
                        children: <Widget>[
                          TgSettingRow(
                            icon: Icons.group_add_outlined,
                            iconGradient: TgIconGradients.green,
                            title: '新建加密小群',
                            onTap: widget.onCreateGroup,
                          ),
                          TgSettingRow(
                            icon: Icons.person_add_alt_1_rounded,
                            iconGradient: TgIconGradients.blue,
                            title: '添加联系人',
                            onTap: widget.onAddDirect,
                          ),
                          TgSettingRow(
                            icon: Icons.bookmark_outline_rounded,
                            iconGradient: TgIconGradients.purple,
                            title: '我的设备 / 文件传输助手',
                            onTap: () async {
                              final messenger = ScaffoldMessenger.of(context);
                              try {
                                final saved = await ctrl.openSavedMessages();
                                if (!mounted) return;
                                widget.onOpenConversation(saved.id);
                              } on Object catch (e) {
                                messenger.showSnackBar(
                                  SnackBar(content: Text('$e')),
                                );
                              }
                            },
                          ),
                        ],
                      ),
                    if (favorites.isNotEmpty) ...<Widget>[
                      const TelegramSectionHeader(text: '星标联系人'),
                      TelegramTileGroup(
                        dividerIndent: 70,
                        children: <Widget>[
                          for (final c in favorites) buildContactRow(c),
                        ],
                      ),
                    ],
                    if (regularContacts.isNotEmpty) ...<Widget>[
                      TelegramSectionHeader(
                        text: favorites.isNotEmpty
                            ? '全部联系人 (${regularContacts.length})'
                            : '联系人 (${regularContacts.length})',
                      ),
                      TelegramTileGroup(
                        dividerIndent: 70,
                        children: <Widget>[
                          for (final c in regularContacts) buildContactRow(c),
                        ],
                      ),
                    ],
                    if (groups.isNotEmpty) ...<Widget>[
                      TelegramSectionHeader(text: '加密小群 (${groups.length})'),
                      TelegramTileGroup(
                        dividerIndent: 70,
                        children: <Widget>[
                          for (final g in groups)
                            TgUserRow(
                              compact: true,
                              leading: TelegramAvatar(
                                name: g.title,
                                size: 44,
                                corners: prefs.avatarCorners,
                                isGroup: true,
                                imagePath: ctrl.avatarPathForConversation(g),
                              ),
                              title: g.title,
                              titleWidget: q.isEmpty
                                  ? null
                                  : Text.rich(
                                      TextSpan(
                                        children: buildHighlightSpans(
                                          text: g.title,
                                          query: q,
                                          baseStyle: TextStyle(
                                            fontSize: 15.5,
                                            fontWeight: FontWeight.w600,
                                            color: TelegramColors.textPrimary,
                                          ),
                                          highlightBg: hlBg,
                                          highlightFg:
                                              TelegramColors.textPrimary,
                                        ),
                                      ),
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                    ),
                              subtitle: g.leftOrRemoved
                                  ? '已退出或已解散 · 旧记录只读'
                                  : '${g.members.length} 位成员',
                              onTap: () => widget.onOpenConversation(g.id),
                            ),
                        ],
                      ),
                    ],
                    if (filteredContacts.isEmpty && groups.isEmpty)
                      Padding(
                        padding: const EdgeInsets.all(40),
                        child: Center(
                          child: Text(
                            q.isEmpty ? '暂无联系人，点右下角添加第一位好友' : '没有匹配的联系人或小群',
                            style: TextStyle(
                              color: TelegramColors.textSecondary,
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ],
          ),
          // 复用 Flutter 原生 FloatingActionButton（搜索态自动淡出）
          Positioned(
            right: 16,
            bottom: widget.bottomReserve + 10,
            child: IgnorePointer(
              ignoring: _searchOpen,
              child: AnimatedOpacity(
                duration: const Duration(milliseconds: 180),
                opacity: _searchOpen ? 0 : 1,
                child: FloatingActionButton(
                  heroTag: 'contacts-add-fab',
                  tooltip: '添加联系人',
                  backgroundColor: TelegramColors.accent,
                  foregroundColor: Colors.white,
                  shape: const CircleBorder(),
                  onPressed: widget.onAddDirect,
                  child: const Icon(Icons.person_add_alt_1_rounded, size: 23),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _onContactAction(
    BuildContext context,
    EchoController ctrl,
    EchoContact c,
    String action,
  ) async {
    switch (action) {
      case 'alias':
        final alias = await showTgPromptDialog(
          context,
          title: '修改本地备注名',
          label: '本地备注（留空恢复对方公开昵称）',
          initialText: c.localAlias,
        );
        if (alias != null) {
          await ctrl.updateContact(id: c.id, localAlias: alias);
        }
        break;
      case 'favorite':
        await ctrl.updateContact(id: c.id, favorite: !c.favorite);
        break;
      case 'mute':
        await ctrl.updateContact(id: c.id, muted: !c.muted);
        break;
      case 'block':
        await ctrl.updateContact(
          id: c.id,
          trustState: c.isBlocked ? 'local' : 'blocked',
        );
        break;
      case 'delete':
        var deleteMsgs = false;
        final ok = await showDialog<bool>(
          context: context,
          builder: (dlgCtx) => StatefulBuilder(
            builder: (ctx, setState) => AlertDialog(
              title: Text('删除联系人「${c.name}」'),
              content: CheckboxListTile(
                value: deleteMsgs,
                contentPadding: EdgeInsets.zero,
                title: const Text('同时删除本地聊天记录'),
                onChanged: (v) => setState(() => deleteMsgs = v ?? false),
              ),
              actions: tgDialogActions(dlgCtx, '确认删除', danger: true),
            ),
          ),
        );
        if (ok == true) {
          await ctrl.deleteContact(c.id, deleteMessages: deleteMsgs);
        }
        break;
    }
  }
}
