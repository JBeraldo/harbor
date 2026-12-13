# GPUI Kit: práticas para o Harbor

A fachada `gpui-kit` reúne GPUI, `base`, `component` e assets. `base` oferece comportamento e infraestrutura; `component` fornece controles estilizados. Adicione `gpui-shell` apenas se o produto precisar hospedar extensões JavaScript. Use as APIs reexportadas pelo Kit para manter as camadas compatíveis. Consulte [arquitetura do Kit](https://gpui-kit.com/docs/) e [instalação](https://gpui-kit.com/docs/installation/).

## Inicialização e janela

O Harbor registra o catálogo de ícones com `application().with_assets(gpui_kit::assets::AllAssets)` e chama `gpui_kit::init(cx)` antes de criar componentes. Em [`main.rs`](../../crates/harbor-gpui/src/main.rs), a janela usa `cx.open_window` com uma única `base::Root` para hospedar os overlays. No macOS, a raiz transparente deixa aparecer o desfoque nativo da janela. Ao usar o helper `gpui_kit::open_window` em outras janelas, lembre que ele já cria a raiz.

Fontes: [Getting Started](https://gpui-kit.com/docs/getting-started/) e [Window](https://gpui-kit.com/docs/window/).

## Componentes e propriedade do estado

- Comece pelos componentes de `gpui_kit::component`, seus estados e eventos documentados. Use `gpui_kit::base` quando for necessário construir uma apresentação própria sobre comportamento reutilizável.
- Crie `Entity<InputState>`, `Entity<EditorState>` e estados similares na view proprietária, não em cada `render`. Atualize-os pela API do componente e assine os eventos relevantes.
- Separe regras de domínio e persistência da apresentação: o Harbor compartilha lógica de dados com `harbor-core`; views coordenam interação e exibem resultados.
- Para tabelas grandes, use `DataTable` e `TableDelegate`, com estado persistente e dados acessados por índice visível. Mantenha seleção, ordenação e edição consistentes quando linhas forem filtradas ou reordenadas. [`grid.rs`](../../crates/harbor-gpui/src/grid.rs) mostra o uso atual.
- Preserve identificadores estáveis, trate vazio, carregamento, erro e desabilitado, e evite reconstruir controles com estado por conveniência.

Consulte o [catálogo de componentes](https://gpui-kit.com/component/) e confira a API específica de cada componente na versão instalada.

## Tema, foco e acessibilidade

- Prefira tokens semânticos do tema a cores locais repetidas. O Harbor configura as cores, as superfícies translúcidas e a resposta ao modo claro ou escuro em [`appearance.rs`](../../crates/harbor-gpui/src/appearance.rs). Verifique contraste e estados de foco, seleção, hover e desabilitado.
- Prefira controles padrão para ações comuns. Para controles customizados, implemente papel, nome acessível, estado e ações apropriados; um ID estável não substitui o nome acessível.
- Garanta navegação por teclado, foco visível, ordem de Tab coerente e retorno de foco após fechar overlays. Atalhos precisam respeitar o contexto e não conflitar com a edição de texto.
- Para texto que precisa ser exposto a tecnologias assistivas, considere `Label` em vez de depender apenas de uma string filha; confira a semântica do componente usado.

Fontes: [Design Guides](https://gpui-kit.com/docs/design-guides/), [Accessibility](https://gpui-kit.com/docs/accessibility/) e [Focus](https://gpui-kit.com/docs/focus/).

## Validação no projeto

```sh
cargo run -p harbor-gpui
cargo test --locked -p harbor-gpui
```

O manifesto habilita `test-support` para testes. Prefira testes de lógica no `harbor-core` quando não dependem de interface e testes GPUI para comportamento de foco, eventos, teclado e interação. Para fluxos de console e revisão de tabela com MySQL e MariaDB descartáveis, execute `scripts/test-gpui-databases.sh`; ele exige Docker. Verifique manualmente mudanças visuais e de acessibilidade nas plataformas relevantes. Veja o [README da aplicação](../../crates/harbor-gpui/README.md) e o [guia de testes](https://gpui-kit.com/docs/test/).

## Revisão de mudanças

1. O estado tem um proprietário claro e sobrevive pelo tempo necessário?
2. Eventos, foco e IDs continuam corretos após atualizações e reordenações?
3. I/O bloqueante está fora da thread de interface e respostas antigas são descartadas?
4. Componentes, tema, teclado e semântica acessível atendem ao fluxo?
5. Os testes adequados cobrem comportamento e falhas relevantes?
