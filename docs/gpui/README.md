# GPUI e GPUI Kit no Harbor

Guias de consulta e boas práticas para a interface nativa em [`crates/harbor-gpui`](../../crates/harbor-gpui/README.md):

- [Fundamentos de GPUI](GPUI.md): entidades, renderização, entrada e tarefas.
- [GPUI Kit e práticas no Harbor](GPUI-KIT.md): inicialização, componentes, dados, acessibilidade e testes.

A aplicação usa `gpui-kit = "0.13"` e os recursos `tree-sitter-sql` e `test-support`; confira as versões resolvidas no [Cargo.lock](../../Cargo.lock) e as features no [manifesto](../../crates/harbor-gpui/Cargo.toml). GPUI Kit reexporta um snapshot versionado do GPUI (`gpui-pre`), por isso a documentação de [GPUI independente](https://gpui.rs/docs/) pode descrever APIs ou instruções de instalação diferentes. Para assinaturas exatas, confira a versão resolvida e a [API do gpui-kit 0.13.0](https://docs.rs/gpui-kit/0.13.0/gpui_kit/).

Estes arquivos são uma síntese adaptada ao Harbor, não uma cópia integral. Fontes: [documentação GPUI](https://gpui.rs/docs/) e [documentação GPUI Kit](https://gpui-kit.com/docs/), em particular seus [Coding Guides](https://gpui-kit.com/docs/coding-guides/). A documentação do Kit é disponibilizada sob [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/); exemplos de código e software sob Apache-2.0. Reavalie estes guias ao atualizar dependências.
