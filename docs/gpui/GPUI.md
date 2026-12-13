# GPUI: fundamentos e boas práticas

Estas orientações resumem a [documentação oficial do GPUI](https://gpui.rs/docs/) e a [documentação do GPUI Kit](https://gpui-kit.com/docs/), adaptadas ao Harbor. Veja o [índice](README.md) para a ressalva sobre versões.

## Estado, entidades e renderização

- `Entity<T>` é um identificador para estado mantido pela aplicação; use `cx.new` para criar uma entidade e os contextos para ler ou alterar seu conteúdo. Uma entidade cujo tipo implementa `Render` pode ser uma view.
- Uma view mantém estado entre renderizações; a árvore de elementos retornada por `render` é reconstruída. Guarde texto, seleção, tarefas e inscrições que precisam sobreviver fora dos elementos temporários.
- Use `RenderOnce` para trechos reutilizáveis descritos por parâmetros; use uma entidade quando o componente possuir estado duradouro, tarefas ou inscrições. Escolha um `Element` customizado apenas quando os elementos existentes não resolverem layout ou pintura.
- Ao alterar estado que afeta a apresentação, chame `cx.notify()` quando necessário para invalidar a view. Use `cx.emit` e eventos tipados para comunicar uma ocorrência sem acoplar a origem ao consumidor.
- Atribua IDs estáveis aos elementos interativos ou com estado associado, únicos no escopo relevante. Em coleções que mudam de ordem, prefira a identidade do domínio ao índice visual.

Fontes: [Entity](https://gpui-kit.com/docs/entity/), [Render](https://gpui-kit.com/docs/render/), [RenderOnce](https://gpui-kit.com/docs/render-once/) e [ElementId](https://gpui-kit.com/docs/element_id/).

## Contextos e eventos

- `App` dá acesso ao estado e aos serviços da aplicação; `Context<T>` acrescenta operações ligadas à entidade atual. `Window` representa a janela e seu estado, não substitui o contexto da aplicação.
- Prefira passar o contexto mais específico que o trabalho precisa e mantenha atualizações curtas. Não mantenha referências emprestadas de contexto, janela ou entidade através de um `await`.
- Use `cx.listener` quando um callback precisar alterar a própria view. Use subscriptions para acompanhar outras entidades; mantenha o handle enquanto a inscrição for necessária ou use `detach` somente quando seu ciclo de vida for intencional.
- Modele comandos de usuário com actions e keybindings; direcione-os pelo foco apropriado. Teste tanto teclado quanto ponteiro, especialmente em diálogos, editores e controles compostos.

Fontes: [Context](https://gpui-kit.com/docs/context/), [Event](https://gpui-kit.com/docs/event/), [Focus](https://gpui-kit.com/docs/focus/) e [Action](https://gpui-kit.com/docs/action/).

## Tarefas e trabalho em segundo plano

- Uma `Task` pendente é cancelada quando seu handle é descartado. Armazene-a, aguarde-a ou faça `detach` deliberadamente; escolha quem pode cancelar o trabalho e quando.
- `cx.spawn` permite coordenar trabalho assíncrono no contexto de interface; operações bloqueantes de banco, disco ou CPU devem ser movidas para `cx.background_spawn` ou outro executor apropriado. Retorne dados próprios e aplique o resultado à entidade no contexto da interface.
- A entidade ou a janela pode ter sido destruída antes do retorno: trate a falha da atualização quando relevante. Evite sobrescrever o estado atual com respostas antigas: compare conexão, operação ou geração antes de aplicar o resultado.
- Trate falhas de operações visíveis ao usuário e mantenha estados de carregamento e cancelamento coerentes. Não use `detach` como forma de ignorar erros sem uma decisão explícita.

O carregamento de completions em [`console/mod.rs`](../../crates/harbor-gpui/src/console/mod.rs) exemplifica trabalho em segundo plano e validação da conexão antes de aplicar o resultado. Consulte [Task](https://gpui-kit.com/docs/task/) e os [Coding Guides](https://gpui-kit.com/docs/coding-guides/) para detalhes do ciclo de vida.

## Desempenho

Mantenha `render` focado em compor a interface; evite consultas de banco, I/O bloqueante e processamento custoso a cada quadro. Para coleções grandes, use virtualização e limite trabalho e alocações por item visível. Meça gargalos antes de adicionar cache e defina sua invalidação. Consulte o [guia de view cache](https://gpui-kit.com/docs/view-cache/) e os guias de listas e tabelas do Kit.
