import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import 'chat_page.dart';
import 'settings_page.dart';

class HomePage extends ConsumerWidget {
  const HomePage({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final ctrl = ref.watch(echoControllerProvider);

    if (ctrl.bootError != null) {
      return Scaffold(
        appBar: AppBar(title: const Text('QQectomy')),
        body: Center(
          child: Padding(
            padding: const EdgeInsets.all(24),
            child: Text(
              'Rust 内核加载失败：\n${ctrl.bootError}',
              textAlign: TextAlign.center,
            ),
          ),
        ),
      );
    }

    if (!ctrl.initialized) {
      return const Scaffold(
        body: Center(child: CircularProgressIndicator()),
      );
    }

    return Scaffold(
      appBar: AppBar(
        title: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            const Text('QQectomy', style: TextStyle(fontSize: 18)),
            Text(
              '⚡ Nostr ${ctrl.connectedRelayCount}/${ctrl.enabledRelayCount}'
              '  ·  ✉️ ${ctrl.emailConfig.enabled ? (ctrl.emailConnected ? '邮箱已连' : '邮箱待机') : '邮箱未配'}',
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ],
        ),
        actions: <Widget>[
          IconButton(
            tooltip: '搜索消息',
            icon: const Icon(Icons.search),
            onPressed: () => _openSearch(context, ctrl),
          ),
          IconButton(
            tooltip: '设置与通道',
            icon: const Icon(Icons.settings_outlined),
            onPressed: () {
              Navigator.of(context).push(
                MaterialPageRoute<void>(builder: (_) => const SettingsPage()),
              );
            },
          ),
        ],
      ),
      body: ctrl.conversations.isEmpty
          ? _EmptyConversations(onAdd: () => _showNewChatSheet(context, ctrl))
          : ListView.separated(
              itemCount: ctrl.conversations.length,
              separatorBuilder: (context, index) =>
                  const Divider(height: 1, indent: 72),
              itemBuilder: (context, idx) {
                final c = ctrl.conversations[idx];
                return ListTile(
                  leading: CircleAvatar(
                    backgroundColor: c.kind == ConversationKind.group
                        ? const Color(0xFF5C6BC0)
                        : const Color(0xFF2AABEE),
                    foregroundColor: Colors.white,
                    child: Icon(
                      c.kind == ConversationKind.group
                          ? Icons.group
                          : Icons.person,
                      size: 20,
                    ),
                  ),
                  title: Row(
                    children: <Widget>[
                      Expanded(
                        child: Text(
                          c.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(fontWeight: FontWeight.w600),
                        ),
                      ),
                      if (c.hasNostr)
                        const Padding(
                          padding: EdgeInsets.only(left: 4),
                          child: Icon(Icons.bolt, size: 14, color: Colors.amber),
                        ),
                      if (c.hasEmail)
                        const Padding(
                          padding: EdgeInsets.only(left: 2),
                          child: Icon(
                            Icons.mail_outline,
                            size: 14,
                            color: Color(0xFF2AABEE),
                          ),
                        ),
                    ],
                  ),
                  subtitle: Text(
                    c.lastMessage.isEmpty ? '点击开始聊天' : c.lastMessage,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                  trailing: c.unreadCount > 0
                      ? CircleAvatar(
                          radius: 11,
                          backgroundColor: const Color(0xFF2AABEE),
                          child: Text(
                            '${c.unreadCount}',
                            style: const TextStyle(
                              fontSize: 11,
                              color: Colors.white,
                            ),
                          ),
                        )
                      : null,
                  onTap: () {
                    Navigator.of(context).push(
                      MaterialPageRoute<void>(
                        builder: (_) => ChatPage(conversationId: c.id),
                      ),
                    );
                  },
                );
              },
            ),
      floatingActionButton: FloatingActionButton(
        tooltip: '新建私聊或小群',
        onPressed: () => _showNewChatSheet(context, ctrl),
        child: const Icon(Icons.edit_outlined),
      ),
    );
  }

  Future<void> _showNewChatSheet(
    BuildContext context,
    EchoController ctrl,
  ) async {
    await showModalBottomSheet<void>(
      context: context,
      builder: (sheetCtx) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            ListTile(
              leading: const Icon(Icons.person_add_alt_1),
              title: const Text('新建私聊（Nostr npub / 邮箱 / 双绑定）'),
              subtitle: const Text('可只填 npub、只填邮箱，或两者都填支持自动兜底'),
              onTap: () {
                Navigator.pop(sheetCtx);
                _showAddDirectDialog(context, ctrl);
              },
            ),
            ListTile(
              leading: const Icon(Icons.group_add),
              title: const Text('新建去中心化小群（≤30人）'),
              subtitle: const Text('支持 NIP-17 加密小群，或邮箱小群兜底'),
              onTap: () {
                Navigator.pop(sheetCtx);
                _showCreateGroupDialog(context, ctrl);
              },
            ),
          ],
        ),
      ),
    );
  }

  Future<void> _showAddDirectDialog(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final nameCtl = TextEditingController();
    final npubCtl = TextEditingController();
    final emailCtl = TextEditingController();
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('添加联系人 / 私聊'),
        content: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              TextField(
                controller: nameCtl,
                decoration: const InputDecoration(labelText: '备注名称'),
              ),
              TextField(
                controller: npubCtl,
                decoration: const InputDecoration(
                  labelText: 'Nostr 公钥（npub1... 或 64位 hex，主力）',
                ),
              ),
              TextField(
                controller: emailCtl,
                keyboardType: TextInputType.emailAddress,
                decoration: const InputDecoration(
                  labelText: '邮箱地址（如 xxx@qq.com，兜底/附件，可选）',
                ),
              ),
            ],
          ),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dlgCtx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dlgCtx, true),
            child: const Text('确定'),
          ),
        ],
      ),
    );
    if (ok != true || !context.mounted) return;
    try {
      final conv = await ctrl.upsertDirectChat(
        name: nameCtl.text,
        npubOrHex: npubCtl.text,
        email: emailCtl.text,
      );
      if (!context.mounted) return;
      await Navigator.of(context).push(
        MaterialPageRoute<void>(
          builder: (_) => ChatPage(conversationId: conv.id),
        ),
      );
    } on Object catch (e) {
      if (!context.mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('$e')),
      );
    }
  }

  Future<void> _showCreateGroupDialog(
    BuildContext context,
    EchoController ctrl,
  ) async {
    final titleCtl = TextEditingController();
    final membersCtl = TextEditingController();
    final ok = await showDialog<bool>(
      context: context,
      builder: (dlgCtx) => AlertDialog(
        title: const Text('新建加密小群'),
        content: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              TextField(
                controller: titleCtl,
                decoration: const InputDecoration(labelText: '群名称'),
              ),
              TextField(
                controller: membersCtl,
                maxLines: 4,
                decoration: const InputDecoration(
                  labelText: '成员列表（每行一个 npub 或邮箱，最多30人）',
                ),
              ),
            ],
          ),
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.pop(dlgCtx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dlgCtx, true),
            child: const Text('创建'),
          ),
        ],
      ),
    );
    if (ok != true || !context.mounted) return;
    final members = membersCtl.text
        .split(RegExp(r'[\n,;]+'))
        .map((s) => s.trim())
        .where((s) => s.isNotEmpty)
        .toList();
    try {
      final conv = await ctrl.createGroupChat(
        title: titleCtl.text,
        members: members,
      );
      if (!context.mounted) return;
      await Navigator.of(context).push(
        MaterialPageRoute<void>(
          builder: (_) => ChatPage(conversationId: conv.id),
        ),
      );
    } on Object catch (e) {
      if (!context.mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('$e')),
      );
    }
  }

  Future<void> _openSearch(BuildContext context, EchoController ctrl) async {
    await showSearch<void>(
      context: context,
      delegate: _MessageSearchDelegate(ctrl),
    );
  }
}

class _EmptyConversations extends StatelessWidget {
  final VoidCallback onAdd;
  const _EmptyConversations({required this.onAdd});

  @override
  Widget build(BuildContext context) => Center(
    child: Padding(
      padding: const EdgeInsets.all(28),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          const Icon(Icons.bolt, size: 52, color: Color(0xFF2AABEE)),
          const SizedBox(height: 12),
          const Text(
            '零服务器轻量 IM',
            style: TextStyle(fontSize: 18, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 6),
          const Text(
            'Nostr 主力秒级端到端加密聊天，\n大附件或离线兜底自动走 QQ 邮箱 / 标准邮箱。',
            textAlign: TextAlign.center,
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

class _MessageSearchDelegate extends SearchDelegate<void> {
  final EchoController ctrl;
  _MessageSearchDelegate(this.ctrl);

  @override
  List<Widget>? buildActions(BuildContext context) => <Widget>[
    IconButton(icon: const Icon(Icons.clear), onPressed: () => query = ''),
  ];

  @override
  Widget? buildLeading(BuildContext context) => IconButton(
    icon: const Icon(Icons.arrow_back),
    onPressed: () => close(context, null),
  );

  @override
  Widget buildResults(BuildContext context) => _buildBody(context);

  @override
  Widget buildSuggestions(BuildContext context) => _buildBody(context);

  Widget _buildBody(BuildContext context) {
    if (query.trim().isEmpty) {
      return const Center(child: Text('输入关键字检索本地 SQLite 消息'));
    }
    return FutureBuilder<List<EchoMessage>>(
      future: ctrl.searchMessages(query),
      builder: (ctx, snap) {
        if (!snap.hasData) {
          return const Center(child: CircularProgressIndicator());
        }
        final list = snap.data!;
        if (list.isEmpty) return const Center(child: Text('无匹配消息'));
        return ListView.builder(
          itemCount: list.length,
          itemBuilder: (c, i) {
            final m = list[i];
            return ListTile(
              title: Text(m.senderName),
              subtitle: Text(
                m.body,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
              trailing: Text(
                m.transport == TransportKind.nostr ? 'Nostr' : '邮箱',
                style: const TextStyle(fontSize: 12),
              ),
              onTap: () {
                close(context, null);
                Navigator.of(context).push(
                  MaterialPageRoute<void>(
                    builder: (_) => ChatPage(conversationId: m.conversationId),
                  ),
                );
              },
            );
          },
        );
      },
    );
  }
}
