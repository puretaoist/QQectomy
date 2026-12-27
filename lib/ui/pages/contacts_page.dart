/// Telegram 风格联系人与小群页（Tab 1）。
library;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/search_field_box.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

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
  final TextEditingController _search = TextEditingController();
  final FocusNode _focus = FocusNode();
  String _query = '';

  @override
  void dispose() {
    _search.dispose();
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final prefs = ref.watch(uiPrefsProvider);
    final ctrl = ref.watch(echoControllerProvider);
    final topInset = MediaQuery.viewPaddingOf(context).top;

    final q = _query.trim().toLowerCase();
    final filtered = ctrl.conversations.where((c) {
      if (q.isEmpty) return true;
      return c.title.toLowerCase().contains(q) ||
          (c.peerEmail?.toLowerCase().contains(q) ?? false) ||
          (c.peerPubkey?.toLowerCase().contains(q) ?? false);
    }).toList();

    final directs =
        filtered.where((c) => c.kind == ConversationKind.direct).toList();
    final groups =
        filtered.where((c) => c.kind == ConversationKind.group).toList();

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '联系人',
            subtitle: '${directs.length} 位联系人 · ${groups.length} 个加密小群',
            actions: <Widget>[
              TgActionBar.iconButton(
                icon: Icons.person_add_alt_1,
                tooltip: '添加联系人',
                onPressed: widget.onAddDirect,
              ),
              TgActionBar.iconButton(
                icon: Icons.group_add_outlined,
                tooltip: '新建加密小群',
                onPressed: widget.onCreateGroup,
              ),
            ],
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
            child: SearchFieldBox(
              controller: _search,
              focusNode: _focus,
              hintText: '搜索昵称 / npub / 邮箱',
              onChanged: (v) => setState(() => _query = v),
              onCleared: () => setState(() => _query = ''),
            ),
          ),
          Container(height: 1, color: TelegramColors.divider),
          Expanded(
            child: ListView(
              padding: EdgeInsets.only(bottom: widget.bottomReserve),
              children: <Widget>[
                TelegramTileGroup(
                  inset: 12,
                  children: <Widget>[
                    TgSettingRow(
                      icon: Icons.person_add_alt_1,
                      iconGradient: TgIconGradients.blue,
                      title: '添加联系人（Nostr npub / 邮箱）',
                      onTap: widget.onAddDirect,
                    ),
                    TgSettingRow(
                      icon: Icons.group_add_outlined,
                      iconGradient: TgIconGradients.green,
                      title: '新建去中心化加密小群（≤30人）',
                      onTap: widget.onCreateGroup,
                    ),
                  ],
                ),
                if (directs.isNotEmpty) ...<Widget>[
                  const TelegramSectionHeader(text: '好友与联系人'),
                  for (final c in directs)
                    TgUserRow(
                      compact: true,
                      leading: TelegramAvatar(
                        name: c.title,
                        size: 44,
                        corners: prefs.avatarCorners,
                      ),
                      title: c.title,
                      subtitle: [
                        if (c.hasNostr) '⚡ Nostr',
                        if (c.peerEmail != null) '✉️ ${c.peerEmail}',
                      ].join('  ·  '),
                      onTap: () => widget.onOpenConversation(c.id),
                    ),
                ],
                if (groups.isNotEmpty) ...<Widget>[
                  const TelegramSectionHeader(text: '加密小群'),
                  for (final g in groups)
                    TgUserRow(
                      compact: true,
                      leading: TelegramAvatar(
                        name: g.title,
                        size: 44,
                        corners: prefs.avatarCorners,
                        isGroup: true,
                      ),
                      title: g.title,
                      subtitle: '${g.members.length} 位成员',
                      onTap: () => widget.onOpenConversation(g.id),
                    ),
                ],
                if (directs.isEmpty && groups.isEmpty)
                  Padding(
                    padding: const EdgeInsets.all(36),
                    child: Center(
                      child: Text(
                        q.isEmpty ? '暂无联系人，点上方添加第一位好友' : '没有匹配的联系人',
                        style: TextStyle(color: TelegramColors.textSecondary),
                      ),
                    ),
                  ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
