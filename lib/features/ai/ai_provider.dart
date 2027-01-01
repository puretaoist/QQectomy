enum AiProvider {
  openai('OpenAI · GPT', 'https://api.openai.com/v1', 'gpt-5-mini'),
  deepseek('DeepSeek', 'https://api.deepseek.com', 'deepseek-flash'),
  qwen(
    '通义千问 · 百炼北京',
    'https://dashscope.aliyuncs.com/compatible-mode/v1',
    'qwen-plus',
  ),
  kimi('Kimi · 月之暗面', 'https://api.moonshot.cn/v1', 'kimi-k3.1-pro'),
  glm('智谱 · GLM', 'https://open.bigmodel.cn/api/paas/v4', 'glm-5.3-flash'),
  doubao('豆包 · 火山方舟', 'https://ark.cn-beijing.volces.com/api/v3'),
  hunyuan('腾讯混元', 'https://api.hunyuan.cloud.tencent.com/v1', 'hunyuan-lite'),
  minimax('MiniMax', 'https://api.minimax.cn/v1', 'MiniMax-M4'),
  gemini(
    'Google · Gemini',
    'https://generativelanguage.googleapis.com/v1beta/openai',
    'gemini-3.8-flash',
  ),
  grok('xAI · Grok', 'https://api.x.ai/v1/responses', 'grok-4.7'),
  mistral('Mistral', 'https://api.mistral.ai/v1', 'mistral-small-latest'),
  ollama('Ollama · 本机', 'http://127.0.0.1:11434/v1'),
  lmStudio('LM Studio · 本机', 'http://127.0.0.1:1234/v1'),
  custom('自定义兼容接口', '');

  const AiProvider(this.label, this.base, [this.model = '']);
  final String label;
  final String base;
  final String model;

  // 只根据实际地址匹配，不单独保存服务商，避免与旧配置或手动修改的地址不一致。
  static AiProvider match(String base) {
    final root = base
        .trim()
        .replaceFirst(RegExp(r'/+$'), '')
        .replaceFirst(RegExp(r'/chat/completions$'), '');
    return values.firstWhere((p) => p.base == root, orElse: () => custom);
  }
}
