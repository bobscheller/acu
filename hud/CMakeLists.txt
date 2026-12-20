cmake_minimum_required(VERSION 3.21)
project(acu-hud VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)
set(CMAKE_AUTORCC ON)

if(APPLE)
    enable_language(OBJCXX)
endif()

find_package(Qt6 REQUIRED COMPONENTS Core Gui Network Qml Quick QuickControls2 Test)

set(ACU_HUD_CORE_SOURCES
    src/theme.h
    src/theme.cpp
    src/ipc_client.h
    src/ipc_client.cpp
    src/overlay_helper.h
    src/overlay_helper.cpp
    src/hud_layout.h
    src/hud_layout.cpp
    src/hud_controller.h
    src/hud_controller.cpp
)

if(APPLE)
    list(APPEND ACU_HUD_CORE_SOURCES src/overlay_helper_macos.mm)
endif()

# Shared object library compiled once; `resources.qrc` is attached to each executable so
# static-archive linkers never strip `Q_CONSTRUCTOR_FUNCTION` resource initializers.
add_library(acu_hud_core OBJECT ${ACU_HUD_CORE_SOURCES})
target_include_directories(acu_hud_core PUBLIC src)
target_link_libraries(acu_hud_core PUBLIC
    Qt6::Core
    Qt6::Gui
    Qt6::Network
    Qt6::Qml
    Qt6::Quick
    Qt6::QuickControls2
)

if(UNIX AND NOT APPLE)
    find_package(LayerShellQt QUIET)
    if(LayerShellQt_FOUND)
        target_link_libraries(acu_hud_core PUBLIC LayerShellQt::Interface)
        target_compile_definitions(acu_hud_core PUBLIC ACU_HAS_LAYERSHELLQT=1)
    else()
        find_library(LAYERSHELLQT_INTERFACE_LIB LayerShellQtInterface)
        if(LAYERSHELLQT_INTERFACE_LIB)
            target_link_libraries(acu_hud_core PUBLIC "${LAYERSHELLQT_INTERFACE_LIB}")
            target_compile_definitions(acu_hud_core PUBLIC ACU_HAS_LAYERSHELLQT=1)
        endif()
    endif()
elseif(APPLE)
    target_link_libraries(acu_hud_core PUBLIC "-framework Cocoa")
elseif(WIN32)
    target_link_libraries(acu_hud_core PUBLIC user32)
endif()

add_executable(acu-hud src/main.cpp src/resources.qrc)
target_link_libraries(acu-hud PRIVATE acu_hud_core)
if(WIN32)
    set_target_properties(acu-hud PROPERTIES WIN32_EXECUTABLE TRUE)
    if(MSVC)
        target_link_options(acu-hud PRIVATE "/ENTRY:mainCRTStartup")
    endif()
endif()

option(ACU_BUILD_TESTS "Build offscreen Qt HUD unit tests" ON)
if(ACU_BUILD_TESTS)
    enable_testing()
    add_executable(acu_hud_tests ../tests/hud_tests/acu_hud_tests.cpp src/resources.qrc)
    target_include_directories(acu_hud_tests PRIVATE ../tests/hud_tests)
    target_link_libraries(acu_hud_tests PRIVATE acu_hud_core Qt6::Test)
    add_test(NAME AcuHudTests COMMAND acu_hud_tests)
    set_tests_properties(AcuHudTests PROPERTIES ENVIRONMENT "QT_QPA_PLATFORM=offscreen")
endif()
