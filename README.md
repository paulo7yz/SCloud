# SCloud — Cliente Nativo de SoundCloud em Rust (Linux Edition)

**SCloud (`paulo7yz/SCloud`)** é um cliente desktop nativo, rápido e leve para o SoundCloud, escrito em **Rust** com interface em **egui** e áudio via **libmpv**. Sem navegador embutido pesado: abre instantaneamente e consome poucos recursos.

Este repositório é um fork otimizado do projeto original `X1ND1/SCloud`, com foco em **uso nativo no Linux** (binário pré-compilado pronto para rodar nas Releases), **correções de capas**, **hidratação e carregamento paralelo de requisições** e **controle manual das recomendações**.

> **Nota:** SCloud é um projeto não oficial para uso pessoal. Não é afiliado ou endossado pelo SoundCloud.

---

## Novidades e Melhorias deste Fork

- **Versão nativa para Linux (x86_64):** Release pronta para download direto (`scloud-linux-x86_64`), sem precisar compilar o código-fonte.
- **Fallback inteligente de capas (Artwork):** Cadeia completa de fallback (`artwork_url` → `calculated_artwork_url` → capa da primeira faixa → avatar do criador) com upgrade automático de resolução (`-t300x300` / `-t500x500`).
- **Hidratação paralela de playlists e estações:** As faixas de playlists e estações agora são carregadas completamente em paralelo (`GET /tracks?ids=...` via `std::thread::scope`), eliminando engasgos e listas incompletas.
- **Carregamento paralelo de perfis (`OpenProfile`):** Requisições de perfil foram paralelizadas via `std::thread::scope`, reduzindo drasticamente o tempo de abertura das páginas de artistas e usuários.
- **Recomendações travadas + Refresh manual (`↻ Refresh`):** A lista **"More of what you like"** não é mais embaralhada ou sobrescrita automaticamente a cada música reproduzida (só preenche quando está vazia), ganhando um botão manual **`↻ Refresh`** (`Action::RefreshRelated`).
- **Correções de compilação e limpeza:** Ajustes de compatibilidade de build em release (`src/api.rs`) e remoção de arquivos temporários de backup.

---

## Screenshots

<p align="center">
  <img src="docs/banner.png" alt="SCloud Banner" width="100%">
</p>
<p align="center">
  <img src="docs/screenshots/home.jpg" alt="Tela inicial com My Wave, tocadas recentemente e recomendações" width="100%">
</p>
<p align="center">
  <img src="docs/screenshots/lyrics.jpg" alt="Letras sincronizadas estilo karaokê" width="100%">
</p>

---

## Download e Instalação (Linux x86_64)

Baixe o binário pré-compilado **`scloud`** (`scloud-linux-x86_64`) na aba **Releases** deste repositório (tag **`v0.2.0-linux`**).

### 1. Instale as dependências de execução

- **Arch / CachyOS:**
  ```bash
  sudo pacman -S mpv ffmpeg
  ```
- **Debian / Ubuntu:**
  ```bash
  sudo apt install libmpv2 ffmpeg
  ```

### 2. Instale o binário para o seu usuário

```bash
chmod +x scloud
mkdir -p ~/.local/bin
mv scloud ~/.local/bin/scloud
```

### 3. Execute

```bash
scloud
```

---

## Recursos Principais

### Reprodução & Biblioteca
- **Busca rápida** com sugestões ao vivo e histórico recente, direto na API v2 do SoundCloud.
- **Player com waveform real** como barra de progresso, fila, shuffle/repeat e sleep timer (15–90 min ou fim da faixa).
- **Menu de contexto (botão direito)** em qualquer faixa: tocar a seguir, adicionar à fila, iniciar rádio da faixa, curtir, adicionar a playlist, baixar ou copiar link.
- **Estatísticas e Biblioteca:** curtidas, histórico, playlists e estatísticas de horas ouvidas, streak e top artistas/faixas.
- **Download em MP3** com capa e metadados embutidos via `ffmpeg`.

### My Wave
- Feed infinito de recomendações baseado nas suas curtidas e histórico, aprendendo com pulos e músicas ouvidas até o fim.
- Modos: **A bit of everything**, **Unfamiliar**, **Favorites**, **Popular**, **Calm**, **Energetic**, **100% music, 0% words**.

### Letras (Karaokê)
- **Letras sincronizadas** via **LRCLIB** com fallback para **Genius**, busca automática por título/artista e clique na linha para pular no áudio.
- Suporte a ajuste fino de offset (`±0.5 s`), letras próprias/LRC e alinhamento opcional offline via `whisper.cpp`.

### Efeitos de Áudio (FX) & Relax Mode
- Presets integrados: **Slowed + Reverb**, **Slowed + Bass**, **Nightcore**, **Sped Up**, **Bass Boost**, **8D**, **Vaporwave**, **Lo-fi**, **Underwater**, **Concert Hall**, **Phone**, **Karaoke**.
- Sliders de velocidade, pitch, reverb, graves e agudos, além de **equalizador de 10 bandas** e normalização de volume.
- **Relax mode (`F10`):** tela cheia com capa, waveform ao vivo, fundo reativo ao áudio e letras centralizadas (`F11` para tela cheia normal).

### Aparência & Extras
- Temas: Dark, Midnight, GTA VI, Ocean e **editor de gradiente customizado** com códigos compartilháveis.
- **Discord Rich Presence** integrado.

---

## Atalhos de Teclado

| Tecla | Ação |
| --- | --- |
| `Space` | Play / Pause |
| `←` / `→` | Avançar / retroceder 5 s (`Shift` para 30 s) |
| `↑` / `↓` | Volume |
| `N` / `P` | Próxima / anterior |
| `L` | Curtir |
| `M` | Mudo |
| `Ctrl+F` | Buscar |
| `F10` | Relax mode |
| `F11` | Tela cheia |
| `F1` | Ajuda de atalhos |
| `Esc` | Fechar pop-ups / sair do relax mode |

---

## Compilar do Código-Fonte

### Linux

```bash
# Arch / CachyOS
sudo pacman -S --needed rust mpv ffmpeg git

# Debian / Ubuntu
sudo apt install libmpv-dev ffmpeg git

# Clone e compile
gh repo clone paulo7yz/SCloud
cd SCloud
cargo build --release

# Instalar para o usuário
cp -f target/release/scloud ~/.local/bin/scloud
chmod +x ~/.local/bin/scloud
```

### Windows

O processo original de build para Windows continua disponível via `setup.bat` e `build-installer.bat`.

---

## Aviso & Licença

SCloud utiliza a API não oficial do SoundCloud (`api-v2.soundcloud.com`). Use apenas para fins pessoais e respeite os direitos dos artistas. Faixas Go+ completas são protegidas por DRM e não são reproduzidas.

Distribuído sob a licença **[MIT](LICENSE)**.
