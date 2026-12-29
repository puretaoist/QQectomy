/// Telegram 风格联系人与小群页（Tab 1）：
/// - 独立「我的设备 / 文件传输助手」入口
/// - 联系人管理（本地备注名编辑、收藏、静音、拉黑、删除时选择是否保留聊天记录）
/// - 加密小群统一显示含自己在内的成员数（≤10 人）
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
    final filteredContacts = ctrl.contacts.where((c) {
      if (q.isEmpty) return true;
      return c.name.toLowerCase().contains(q) ||
          c.localAlias.toLowerCase().contains(q) ||
          c.publicName.toLowerCase().contains(q) ||
          (c.email?.toLowerCase().contains(q) ?? false) ||
          (c.pubkeyHex?.toLowerCase().contains(q) ?? false);
    }).toList();

    final groups = ctrl.acceptedConversations
        .where((c) => c.kind == ConversationKind.group)
        .where((g) => q.isEmpty || g.title.toLowerCase().contains(q))
        .toList();

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: '联系人',
            subtitle: '${filteredContacts.length} 位联系人 · ${groups.length} 个加密小群',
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
              hintText: '搜索备注 / 昵称 / npub / 邮箱',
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
                      title: '新建去中心化加密小群（≤$kGroupMaxMembers人）',
                      onTap: widget.onCreateGroup,
                    ),
                    TgSettingRow(
                      icon: Icons.bookmark_outline,
                      iconGradient: TgIconGradients.purple,
                      title: '我的设备 / 文件传输助手',
                      onTap: () async {
                        final messenger = ScaffoldMessenger.of(context);
                        try {
                          final saved = await ctrl.openSavedMessages();
                          if (!mounted) return;
                          widget.onOpenConversation(saved.id);
                        } on Object catch (e) {
                          messenger.showSnackBar(SnackBar(content: Text('$e')));
                        }
                      },
                    ),
                  ],
                ),
                if (filteredContacts.isNotEmpty) ...<Widget>[
                  const TelegramSectionHeader(text: '好友与联系人'),
                  for (final c in filteredContacts)
                    TgUserRow(
                      compact: true,
                      leading: TelegramAvatar(
                        name: c.name,
                        size: 44,
                        corners: prefs.avatarCorners,
                        imagePath: c.avatarPath,
                      ),
                      title: '${c.favorite ? "★ " : ""}${c.name}',
                      subtitle: [
                        c.trustLabel,
                        if (c.muted) '已静音',
                        if (c.hasNostr) 'Nostr',
                        if (c.hasEmail) c.email,
                      ].join(' · '),
                      trailing: PopupMenuButton<String>(
                        icon: Icon(
                          Icons.more_vert,
                          size: 18,
                          color: TelegramColors.textSecondary,
                        ),
                        onSelected: (v) =>
                            _onContactAction(context, ctrl, c, v),
                        itemBuilder: (_) => <PopupMenuEntry<String>>[
                          const PopupMenuItem<String>(
                            value: 'alias',
                            child: Text('修改本地备注名'),
                          ),
                          PopupMenuItem<String>(
                            value: 'favorite',
                            child: Text(c.favorite ? '取消收藏' : '收藏联系人'),
                          ),
                          PopupMenuItem<String>(
                            value: 'mute',
                            child: Text(c.muted ? '取消静音' : '静音通知'),
                          ),
                          PopupMenuItem<String>(
                            value: 'block',
                            child: Text(c.isBlocked ? '取消拉黑' : '拉黑该联系人'),
                          ),
                          const PopupMenuDivider(),
                          const PopupMenuItem<String>(
                            value: 'delete',
                            child: Text('删除本地联系人'),
                          ),
                        ],
                      ),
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
                        imagePath: ctrl.avatarPathForConversation(g),
                      ),
                      title: g.title,
                      subtitle: g.leftOrRemoved
                          ? '已退出或已解散 · 旧记录只读'
                          : '${g.members.length} 位成员（含自己）',
                      onTap: () => widget.onOpenConversation(g.id),
                    ),
                ],
                if (filteredContacts.isEmpty && groups.isEmpty)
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

  Future<void> _onContactAction(
    BuildContext context,
    EchoController ctrl,
    EchoContact c,
    String action,
  ) async {
    switch (action) {
      case 'alias':
        final ctl = TextEditingController(text: c.localAlias);
        final ok = await showDialog<bool>(
          context: context,
          builder: (dlgCtx) => AlertDialog(
            title: const Text('修改本地备注名'),
            content: TextField(
              controller: ctl,
              autofocus: true,
              decoration: const InputDecoration(
                labelText: '本地备注（留空恢复对方公开昵称）',
              ),
            ),
            actions: <Widget>[
              TextButton(
                onPressed: () => Navigator.pop(dlgCtx, false),
                child: const Text('取消'),
              ),
              FilledButton(
                onPressed: () => Navigator.pop(dlgCtx, true),
                child: const Text('保存'),
              ),
            ],
          ),
        );
        if (ok == true) {
          final alias = ctl.text;
          ctl.dispose();
          await ctrl.updateContact(id: c.id, localAlias: alias);
        } else {
          ctl.dispose();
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
              actions: <Widget>[
                TextButton(
                  onPressed: () => Navigator.pop(dlgCtx, false),
                  child: const Text('取消'),
                ),
                FilledButton(
                  style: FilledButton.styleFrom(
                    backgroundColor: TelegramColors.danger,
                  ),
                  onPressed: () => Navigator.pop(dlgCtx, true),
                  child: const Text('确认删除'),
                ),
              ],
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
