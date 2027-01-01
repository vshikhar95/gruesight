# gruesight adapter for NXEngine-evo: all of the game's own sources, with a few -D renames, plus the adapter.
cmake_minimum_required(VERSION 3.10)
project(nx_gruesight CXX)

set(NX ${CMAKE_CURRENT_SOURCE_DIR}/..)
set(CMAKE_MODULE_PATH ${NX}/cmake/Modules)
find_package(SDL2 REQUIRED)
find_package(SDL2_mixer REQUIRED)
find_package(SDL2_image REQUIRED)
find_package(PNG REQUIRED)
find_package(JPEG REQUIRED)
find_package(Threads REQUIRED)
include_directories(${SDL2_INCLUDE_DIR} ${SDL2_MIXER_INCLUDE_DIR} ${SDL2_IMAGE_INCLUDE_DIR} ${PNG_PNG_INCLUDE_DIR}
                    ${NX}/deps ${NX} ${NX}/src ${CMAKE_CURRENT_SOURCE_DIR})
add_compile_options(-std=c++11)

# the source folders upstream's CMakeLists.txt builds
set(SOURCES "")
foreach(dir "" TextBox/ autogen/ common/ Utils/ endgame/ graphics/ intro/ pause/ siflib/ sound/ i18n/)
  file(GLOB part "${NX}/src/${dir}[a-zA-Z]*.cpp")
  list(APPEND SOURCES ${part})
endforeach()
file(GLOB_RECURSE part "${NX}/src/ai/[a-zA-Z]*.cpp")
list(APPEND SOURCES ${part})
# misc.cpp is compiled through game/misc_rng.cpp, to reach its RNG seed
list(REMOVE_ITEM SOURCES ${NX}/src/common/misc.cpp)
add_library(nxgame STATIC ${SOURCES} game/misc_rng.cpp game/textbox_hook.cpp game/loop_hook.cpp)
target_compile_options(nxgame PRIVATE -w)

set_source_files_properties(${NX}/src/main.cpp PROPERTIES COMPILE_DEFINITIONS
  "main=nx_game_main;SDL_GetTicks=pt_SDL_GetTicks;SDL_free=pt_SDL_free;SDL_ShowSimpleMessageBox=pt_ShowMessageBox;input_poll=pt_input_poll;settings_load=pt_settings_load;file_exists=pt_file_exists;flip=pt_flip;isWindowVisible=pt_isWindowVisible")
set_source_files_properties(game/loop_hook.cpp PROPERTIES COMPILE_DEFINITIONS
  "flip=pt_flip;isWindowVisible=pt_isWindowVisible")
set_source_files_properties(${NX}/src/ResourceManager.cpp PROPERTIES COMPILE_DEFINITIONS
  "SDL_GetPrefPath=pt_GetPrefPath;SDL_GetBasePath=pt_GetBasePath")
set_source_files_properties(${NX}/src/ObjManager.cpp PROPERTIES COMPILE_DEFINITIONS
  "CreateObject=pt_CreateObject_impl;CreateBullet=pt_CreateBullet_impl")
set_source_files_properties(${NX}/src/tsc.cpp game/textbox_hook.cpp PROPERTIES COMPILE_DEFINITIONS
  "AddText=pt_tsc_AddText")

add_executable(nx-adapter adapter.cpp)
target_compile_options(nx-adapter PRIVATE -Wall -Wno-unused-function)
target_link_libraries(nx-adapter nxgame ${SDL2_LIBRARY} ${SDL2_MIXER_LIBRARY} ${SDL2_IMAGE_LIBRARY} ${PNG_LIBRARY}
                      ${JPEG_LIBRARY} Threads::Threads)
