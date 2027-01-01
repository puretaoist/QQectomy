/// 对齐 Telegram `DialogsActivity` 的聊天列表 Tab（含下拉刷新、消息请求横幅与全局搜索结果）。
library;

import 'package:flutter/material.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/chat_search_bar.dart';
import '../widgets/conversation_row.dart';
import '../widgets/glass_surface.dart';
import '../widgets/message_requests_banner.dart';
import '../widgets/telegram_avatar.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

class ChatsTab extends StatelessWidget {
  const ChatsTab({
    super.key,
    required this.ctrl,
    required this.prefs,
    required this.wide,
    required this.bottomReserve,
    required this.scrollController,
    required this.selectedConversationId,
    required this.searchOpen,
    required this.searchController,
    required this.searchFocus,
    required this.searchQuery,
    required this.msgSearching,
    required this.msgSearchHits,
    required this.onToggleSearch,
    required this.onSearchChanged,
    required this.onToggleDark,
    required this.onNewChat,
    required this.onOpenConversation,
  });

  final EchoController ctrl;
  final UiPrefs prefs;
  final bool wide;
  final double bottomReserve;
  final ScrollController scrollController;
  final String? selectedConversationId;
  final bool searchOpen;
  final TextEditingController searchController;
  final FocusNode searchFocus;
  final String searchQuery;
  final bool msgSearching;
  final List<EchoMessage> msgSearchHits;
  final ValueChanged<bool> onToggleSearch;
  final ValueChanged<String> onSearchChanged;
  final VoidCallback onToggleDark;
  final VoidCallback onNewChat;
  final void Function(String convId, {String? jumpMessageId})
      onOpenConversation;

  @override
  Widget build(BuildContext context) {
    final topInset = MediaQuery.viewPaddingOf(context).top;
    final tokens = splitSearchTokens(searchQuery);
    final q = searchQuery.trim();
    final acceptedConvs = ctrl.acceptedConversations;
    final activeConvs = ctrl.activeConversations;
    final archivedConvs = ctrl.archivedConversations;
    final pendingReqs = ctrl.pendingRequests;

    bool matchesAll(String haystack) {
      final lower = haystack.toLowerCase();
      return tokens.every(lower.contains);
    }

    final filteredConvs = tokens.isEmpty
        ? activeConvs
        : acceptedConvs
            .where(
              (c) => matchesAll(
                '${c.title} ${c.lastMessage} ${c.peerEmail ?? ''} ${c.peerPubkey ?? ''}',
              ),
            )
            .toList();
    final convIdsInFilter = filteredConvs.map((c) => c.id).toSet();
    final matchedContacts = tokens.isEmpty
        ? const <EchoContact>[]
        : ctrl.contacts
            .where(
              (c) =>
                  !c.isBlocked &&
                  !convIdsInFilter.contains(c.id) &&
                  matchesAll(
                    '${c.name} ${c.email ?? ''} ${c.pubkeyHex ?? ''}',
                  ),
            )
            .toList();
    final convTitleById = <String, String>{
      for (final c in ctrl.conversations) c.id: c.title,
    };
    final hlBg = TelegramColors.accent.withValues(
      alpha: TelegramColors.isDark ? 0.34 : 0.22,
    );

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: Column(
        children: <Widget>[
          TgActionBar(
            topInset: topInset,
            title: 'QQectomy',
            subtitle:
                'Nostr ${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount}'
                '  ·  ${ctrl.emailConfig.enabled ? (ctrl.emailConnected ? "邮箱已连" : "邮箱待机") : "邮箱未配"}',
            searching: searchOpen,
            searchController: searchController,
            searchFocus: searchFocus,
            searchHint: '搜索对话或本地消息',
            onSearchChanged: onSearchChanged,
            onSearchCleared: () => onSearchChanged(''),
            onExitSearch: () => onToggleSearch(false),
            actions: <Widget>[
              TgActionBar.iconButton(
                icon: Icons.search_rounded,
                tooltip: '搜索',
                onPressed: () => onToggleSearch(true),
              ),
              TgActionBar.iconButton(
                icon: prefs.dark
                    ? Icons.light_mode_outlined
                    : Icons.dark_mode_outlined,
                tooltip: prefs.dark ? '切换浅色模式' : '切换夜间模式',
                onPressed: onToggleDark,
              ),
              TgActionBar.iconButton(
                icon: Icons.edit_outlined,
                tooltip: '新建私聊或加密小群',
                onPressed: onNewChat,
              ),
            ],
          ),
          if (!prefs.disableDividers) const Divider(),
          Expanded(
            child: RefreshIndicator(
              onRefresh: ctrl.resumeSync,
              color: TelegramColors.accent,
              backgroundColor: TelegramColors.bgHeader,
              child: acceptedConvs.isEmpty && pendingReqs.isEmpty && q.isEmpty
                  ? ListView(
                      physics: const AlwaysScrollableScrollPhysics(),
                      padding: EdgeInsets.only(top: 100, bottom: bottomReserve),
                      children: <Widget>[
                        _EmptyConversations(onAdd: onNewChat),
                      ],
                    )
                  : ListView(
                      controller: scrollController,
                      physics: const AlwaysScrollableScrollPhysics(),
                      padding: EdgeInsets.only(bottom: bottomReserve),
                      children: <Widget>[
                        if (pendingReqs.isNotEmpty && q.isEmpty)
                          MessageRequestsBanner(
                            requests: pendingReqs,
                            onRespond: (cid, action) =>
                                ctrl.respondMessageRequest(
                              conversationId: cid,
                              action: action,
                            ),
                          ),
                        if (archivedConvs.isNotEmpty && q.isEmpty)
                          _ArchivedChatsRow(
                            archived: archivedConvs,
                            onTap: () => _showArchivedSheet(context),
                          ),
                        for (int i = 0;
                            i < filteredConvs.length;
                            i++) ...<Widget>[
                          ConversationRow(
                            conversation: filteredConvs[i],
                            selected: wide &&
                                filteredConvs[i].id == selectedConversationId,
                            avatarPath: ctrl.avatarPathForConversation(
                              filteredConvs[i],
                            ),
                            avatarCorners: prefs.avatarCorners,
                            isBot: ctrl.isBotConversation(filteredConvs[i]),
                            typingLabel: ctrl.typingLabelFor(filteredConvs[i].id),
                            onTap: () => onOpenConversation(
                              filteredConvs[i].id,
                            ),
                            onLongPress: () => _showConversationActions(
                              context,
                              filteredConvs[i],
                            ),
                          ),
                          if (!prefs.disableDividers &&
                              i + 1 < filteredConvs.length)
                            const Divider(indent: 72, endIndent: 16),
                        ],
                        if (q.isNotEmpty && matchedContacts.isNotEmpty) ...<Widget>[
                          Padding(
                            padding: const EdgeInsets.fromLTRB(16, 14, 16, 6),
                            child: Text(
                              '联系人 (${matchedContacts.length})',
                              style: TextStyle(
                                fontSize: 13,
                                fontWeight: FontWeight.w600,
                                color: TelegramColors.accent,
                              ),
                            ),
                          ),
                          for (final contact in matchedContacts)
                            ListTile(
                              dense: true,
                              leading: TelegramAvatar(
                                name: contact.name,
                                size: 38,
                                corners: prefs.avatarCorners,
                                imagePath: contact.avatarPath,
                              ),
                              title: Text.rich(
                                TextSpan(
                                  children: buildHighlightSpans(
                                    text: contact.name,
                                    query: q,
                                    baseStyle: TextStyle(
                                      color: TelegramColors.textPrimary,
                                      fontWeight: FontWeight.w600,
                                      fontSize: 15,
                                    ),
                                    highlightBg: hlBg,
                                    highlightFg: TelegramColors.textPrimary,
                                  ),
                                ),
                              ),
                              subtitle: Text(
                                contact.email?.isNotEmpty == true
                                    ? contact.email!
                                    : (contact.pubkeyHex ?? ''),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  color: TelegramColors.textSecondary,
                                  fontSize: 12.5,
                                ),
                              ),
                              onTap: () => onOpenConversation(contact.id),
                            ),
                        ],
                        if (q.isNotEmpty) ...<Widget>[
                          if (msgSearching && msgSearchHits.isEmpty)
                            const Padding(
                              padding: EdgeInsets.symmetric(vertical: 20),
                              child: Center(
                                child: SizedBox(
                                  width: 20,
                                  height: 20,
                                  child: CircularProgressIndicator(
                                    strokeWidth: 2,
                                  ),
                                ),
                              ),
                            )
                          else if (msgSearchHits.isNotEmpty) ...<Widget>[
                            Padding(
                              padding: const EdgeInsets.fromLTRB(16, 14, 16, 6),
                              child: Text(
                                '本地消息记录 (${msgSearchHits.length})',
                                style: TextStyle(
                                  fontSize: 13,
                                  fontWeight: FontWeight.w600,
                                  color: TelegramColors.accent,
                                ),
                              ),
                            ),
                            for (final m in msgSearchHits)
                              ListTile(
                                dense: true,
                                title: Row(
                                  children: <Widget>[
                                    Expanded(
                                      child: Text(
                                        convTitleById[m.conversationId] ??
                                            m.senderName,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          color: TelegramColors.textPrimary,
                                          fontWeight: FontWeight.w600,
                                        ),
                                      ),
                                    ),
                                    const SizedBox(width: 8),
                                    Text(
                                      formatSearchTimestamp(m.createdAt),
                                      style: TextStyle(
                                        fontSize: 11.5,
                                        color: TelegramColors.textMuted,
                                      ),
                                    ),
                                  ],
                                ),
                                subtitle: Text.rich(
                                  TextSpan(
                                    children: <InlineSpan>[
                                      if (m.outgoing)
                                        TextSpan(
                                          text: '我: ',
                                          style: TextStyle(
                                            color: TelegramColors.accent,
                                            fontWeight: FontWeight.w500,
                                          ),
                                        )
                                      else if (convTitleById[
                                                  m.conversationId] !=
                                              null &&
                                          convTitleById[m.conversationId] !=
                                              m.senderName)
                                        TextSpan(
                                          text: '${m.senderName}: ',
                                          style: TextStyle(
                                            color: TelegramColors.accent,
                                            fontWeight: FontWeight.w500,
                                          ),
                                        ),
                                      ...buildHighlightSpans(
                                        text: m.body.isNotEmpty
                                            ? (m.attachmentName != null
                                                ? '${m.body} · ${m.attachmentName}'
                                                : m.body)
                                            : '[附件] ${m.attachmentName ?? ''}',
                                        query: q,
                                        baseStyle: TextStyle(
                                          color: TelegramColors.textSecondary,
                                        ),
                                        highlightBg: hlBg,
                                        highlightFg: TelegramColors.textPrimary,
                                      ),
                                    ],
                                  ),
                                  maxLines: 2,
                                  overflow: TextOverflow.ellipsis,
                                ),
                                trailing: Text(
                                  switch (m.transport) {
                                    TransportKind.p2p => 'P2P',
                                    TransportKind.nostr => 'Nostr',
                                    TransportKind.email => '邮箱',
                                  },
                                  style: TextStyle(
                                    fontSize: 11.5,
                                    color: TelegramColors.textMuted,
                                  ),
                                ),
                                onTap: () => onOpenConversation(
                                  m.conversationId,
                                  jumpMessageId: m.id,
                                ),
                              ),
                          ] else if (filteredConvs.isEmpty &&
                              matchedContacts.isEmpty)
                            Padding(
                              padding: const EdgeInsets.all(32),
                              child: Center(
                                child: Text(
                                  '没有匹配的对话、联系人或消息',
                                  style: TextStyle(
                                    color: TelegramColors.textSecondary,
                                  ),
                                ),
                              ),
                            ),
                        ],
                      ],
                    ),
            ),
          ),
        ],
      ),
    );
  }

  void _showArchivedSheet(BuildContext context) {
    final archived = ctrl.archivedConversations;
    showGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => ConstrainedBox(
        constraints: BoxConstraints(
          maxHeight: MediaQuery.sizeOf(context).height * 0.65,
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.fromLTRB(18, 14, 12, 8),
              child: Row(
                children: <Widget>[
                  Expanded(
                    child: Text(
                      '已归档对话 (${archived.length})',
                      style: TextStyle(
                        fontSize: 17,
                        fontWeight: FontWeight.w700,
                        color: TelegramColors.textPrimary,
                      ),
                    ),
                  ),
                  IconButton(
                    icon: Icon(
                      Icons.close_rounded,
                      color: TelegramColors.textSecondary,
                    ),
                    onPressed: () => Navigator.of(sheetCtx).pop(),
                  ),
                ],
              ),
            ),
            const Divider(),
            Flexible(
              child: ListView.builder(
                shrinkWrap: true,
                itemCount: archived.length,
                itemBuilder: (_, i) {
                  final c = archived[i];
                  return ConversationRow(
                    conversation: c,
                    selected: false,
                    avatarPath: ctrl.avatarPathForConversation(c),
                    avatarCorners: prefs.avatarCorners,
                    isBot: ctrl.isBotConversation(c),
                    typingLabel: ctrl.typingLabelFor(c.id),
                    onTap: () {
                      Navigator.of(sheetCtx).pop();
                      onOpenConversation(c.id);
                    },
                    onLongPress: () {
                      Navigator.of(sheetCtx).pop();
                      _showConversationActions(context, c);
                    },
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }

  void _showConversationActions(BuildContext context, EchoConversation conv) {
    final messenger = ScaffoldMessenger.of(context);
    showGlassSheet<void>(
      context: context,
      builder: (sheetCtx) => ListView(
        shrinkWrap: true,
        padding: const EdgeInsets.symmetric(vertical: 8),
        children: <Widget>[
          ListTile(
            leading: Icon(
              conv.pinned ? Icons.push_pin_rounded : Icons.push_pin_outlined,
              color: TelegramColors.accent,
            ),
            title: Text(conv.pinned ? '取消置顶' : '置顶对话'),
            onTap: () {
              Navigator.of(sheetCtx).pop();
              runWithErrorSnackBar(
                messenger,
                () => ctrl.setConversationFlags(
                  conversationId: conv.id,
                  pinned: !conv.pinned,
                ),
              );
            },
          ),
          ListTile(
            leading: Icon(
              conv.archived ? Icons.unarchive_outlined : Icons.archive_outlined,
              color: TelegramColors.accent,
            ),
            title: Text(conv.archived ? '移出归档' : '归档对话'),
            onTap: () {
              Navigator.of(sheetCtx).pop();
              runWithErrorSnackBar(
                messenger,
                () => ctrl.setConversationFlags(
                  conversationId: conv.id,
                  archived: !conv.archived,
                ),
              );
            },
          ),
          ListTile(
            leading: Icon(
              Icons.cleaning_services_outlined,
              color: TelegramColors.danger,
            ),
            title: Text(
              '清空本地聊天记录',
              style: TextStyle(color: TelegramColors.danger),
            ),
            onTap: () async {
              Navigator.of(sheetCtx).pop();
              final ok = await showTgConfirmDialog(
                context,
                title: '清空本地聊天记录？',
                content: '仅删除本机该会话的全部历史消息，不影响对方设备。',
                confirmLabel: '清空',
                danger: true,
              );
              if (ok) {
                await runWithErrorSnackBar(
                  messenger,
                  () => ctrl.clearConversation(conv.id),
                  successText: '已清空本地聊天记录',
                );
              }
            },
          ),
        ],
      ),
    );
  }
}

class _ArchivedChatsRow extends StatelessWidget {
  const _ArchivedChatsRow({
    required this.archived,
    required this.onTap,
  });

  final List<EchoConversation> archived;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final unread = archived.fold<int>(0, (s, c) => s + c.unreadCount);
    final preview = archived.take(3).map((c) => c.title).join('、');
    return Material(
      color: Colors.transparent,
      child: InkWell(
        onTap: onTap,
        child: SizedBox(
          height: 62,
          child: Padding(
            padding: const EdgeInsets.symmetric(
              horizontal: TelegramMetrics.chatRowPadding,
            ),
            child: Row(
              children: <Widget>[
                Container(
                  width: TelegramMetrics.avatarSize,
                  height: TelegramMetrics.avatarSize,
                  decoration: BoxDecoration(
                    color: TelegramColors.textMuted.withValues(alpha: 0.22),
                    shape: BoxShape.circle,
                  ),
                  child: Icon(
                    Icons.archive_outlined,
                    color: TelegramColors.textSecondary,
                    size: 24,
                  ),
                ),
                const SizedBox(width: TelegramMetrics.chatAvatarGap),
                Expanded(
                  child: Column(
                    mainAxisAlignment: MainAxisAlignment.center,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(
                        '已归档对话 (${archived.length})',
                        style: TextStyle(
                          fontSize: 15.5,
                          fontWeight: FontWeight.w600,
                          color: TelegramColors.textPrimary,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        preview,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: 13.5,
                          color: TelegramColors.textSecondary,
                        ),
                      ),
                    ],
                  ),
                ),
                if (unread > 0)
                  Container(
                    constraints: const BoxConstraints(minWidth: 22),
                    height: 22,
                    padding: const EdgeInsets.symmetric(horizontal: 6),
                    decoration: BoxDecoration(
                      color: TelegramColors.textMuted,
                      borderRadius: BorderRadius.circular(11),
                    ),
                    alignment: Alignment.center,
                    child: Text(
                      '$unread',
                      style: const TextStyle(
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                        color: Colors.white,
                      ),
                    ),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _EmptyConversations extends StatelessWidget {
  const _EmptyConversations({required this.onAdd});
  final VoidCallback onAdd;

  @override
  Widget build(BuildContext context) => Center(
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 28),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Icon(Icons.bolt, size: 54, color: TelegramColors.accent),
              const SizedBox(height: 12),
              Text(
                '零服务器轻量 IM',
                style: TextStyle(
                  fontSize: 18,
                  fontWeight: FontWeight.w600,
                  color: TelegramColors.textPrimary,
                ),
              ),
              const SizedBox(height: 6),
              Text(
                'Nostr 主力秒级端到端加密聊天，\n大附件或离线兜底自动走 QQ 邮箱 / 标准邮箱。',
                textAlign: TextAlign.center,
                style: TextStyle(
                  fontSize: 13.5,
                  color: TelegramColors.textSecondary,
                ),
              ),
              const SizedBox(height: 18),
              FilledButton.icon(
                onPressed: onAdd,
                icon: const Icon(Icons.person_add_alt_1),
                label: const Text('添加第一位联系人'),
              ),
            ],
          ),
        ),
      );
}
